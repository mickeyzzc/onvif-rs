//! PTZ client family — the port of the onvif-go `ptz` package (movement,
//! status, presets, preset tours, home position, configurations, nodes,
//! auxiliary commands, service capabilities).

use std::time::Duration;

use super::device::{attr_get, esc, tail_is, walk_local, xml_bool, xml_int, Step};
use super::media::{find_desc, parse_xml_tree, FloatRange, IntRange, XmlElem};
use super::{ClientError, SoapClient};

/// tptz (PTZ service) and tt (schema) namespaces.
const PTZ_NS: &str = "http://www.onvif.org/ver20/ptz/wsdl";
const TT_NS: &str = "http://www.onvif.org/ver10/schema";

fn xml_float(s: &str) -> f64 {
    s.trim().parse().unwrap_or(0.0)
}

/// A 2D pan/tilt vector (`x`/`y` attributes, space-qualified).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Vector2D {
    pub x: f64,
    pub y: f64,
    pub space: String,
}

/// A 1D zoom vector (`x` attribute).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Vector1D {
    pub x: f64,
    pub space: String,
}

/// A PTZ position/translation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PtzVector {
    pub pan_tilt: Option<Vector2D>,
    pub zoom: Option<Vector1D>,
}

/// A PTZ speed.
pub type PtzSpeed = PtzVector;

/// Movement status strings (`IDLE`, `MOVING`, `UNKNOWN`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MoveStatus {
    pub pan_tilt: String,
    pub zoom: String,
}

/// One PTZ status snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PtzStatus {
    pub position: PtzVector,
    pub move_status: Option<MoveStatus>,
    pub error: String,
    pub utc_time: String,
}

/// One named preset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PtzPreset {
    pub token: String,
    pub name: String,
}

/// One PTZ configuration.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PtzConfiguration {
    pub token: String,
    pub name: String,
    pub use_count: i32,
    pub node_token: String,
    pub default_absolute_pantilt_position_space: String,
    pub default_absolute_zoom_position_space: String,
    pub default_relative_pantilt_translation_space: String,
    pub default_relative_zoom_translation_space: String,
    pub default_continuous_pantilt_velocity_space: String,
    pub default_continuous_zoom_velocity_space: String,
    pub default_ptz_speed: PtzSpeed,
    pub default_ptz_timeout: String,
    pub pan_tilt_limits_x_range: Option<(f64, f64)>,
    pub pan_tilt_limits_y_range: Option<(f64, f64)>,
    pub zoom_limits_x_range: Option<(f64, f64)>,
    /// Structured pan/tilt limits (`tt:PanTiltLimits/Range`); populated by
    /// `GetConfiguration` alongside the flat `*_range` convenience fields
    /// and written by `SetConfiguration`.
    pub pan_tilt_limits: Option<PanTiltLimits>,
    /// Structured zoom limits (`tt:ZoomLimits/Range`).
    pub zoom_limits: Option<ZoomLimits>,
}

/// `tt:PanTiltLimits` — a 2D space range.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PanTiltLimits {
    pub range: Option<Space2DDescription>,
}

/// `tt:ZoomLimits` — a 1D space range.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ZoomLimits {
    pub range: Option<Space1DDescription>,
}

/// Coordinate spaces a device supports (`tt:PTZSpaces`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PtzSpaces {
    pub absolute_pan_tilt_position_space: Vec<Space2DDescription>,
    pub absolute_zoom_position_space: Vec<Space1DDescription>,
    pub relative_pan_tilt_translation_space: Vec<Space2DDescription>,
    pub relative_zoom_translation_space: Vec<Space1DDescription>,
    pub continuous_pan_tilt_velocity_space: Vec<Space2DDescription>,
    pub continuous_zoom_velocity_space: Vec<Space1DDescription>,
}

/// `GetConfigurationOptions`: the valid spaces and timeout range of a PTZ
/// configuration.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PtzConfigurationOptions {
    pub spaces: PtzSpaces,
    pub ptz_timeout: Duration,
}

/// One PTZ node (the movement unit a configuration binds to).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PtzNode {
    pub token: String,
    pub name: String,
    pub pan_tilt_limits: Option<(f64, f64, f64, f64)>,
    pub zoom_limits: Option<(f64, f64)>,
    pub maximum_number_of_presets: i32,
    pub home_supported: bool,
    pub auxiliary: bool,
    pub supported_pantilt_spaces: Vec<String>,
    pub supported_zoom_spaces: Vec<String>,
    /// Optional PresetTour capability (`tt:PTZPresetTourSupported`); `None`
    /// means the node does not advertise preset tours.
    pub supported_preset_tour: Option<PtzPresetTourSupported>,
}

/// Optional PresetTour capability of a PTZ node.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PtzPresetTourSupported {
    pub maximum_number_of_preset_tours: i32,
    pub operations: Vec<PresetTourOperation>,
}

/// Read-only state of a preset tour (`tt:PTZPresetTourState`).
pub type PresetTourState = String;

pub const PRESET_TOUR_STATE_IDLE: &str = "Idle";
pub const PRESET_TOUR_STATE_TOURING: &str = "Touring";
pub const PRESET_TOUR_STATE_PAUSED: &str = "Paused";
pub const PRESET_TOUR_STATE_EXTENDED: &str = "Extended";

/// Travel direction of a preset tour (`tt:PTZPresetTourDirection`).
pub type PresetTourDirection = String;

pub const PRESET_TOUR_DIRECTION_FORWARD: &str = "Forward";
pub const PRESET_TOUR_DIRECTION_BACKWARD: &str = "Backward";
pub const PRESET_TOUR_DIRECTION_EXTENDED: &str = "Extended";

/// Action sent to OperatePresetTour (`tt:PTZPresetTourOperation`).
pub type PresetTourOperation = String;

pub const PRESET_TOUR_OPERATION_START: &str = "Start";
pub const PRESET_TOUR_OPERATION_STOP: &str = "Stop";
pub const PRESET_TOUR_OPERATION_PAUSE: &str = "Pause";
pub const PRESET_TOUR_OPERATION_EXTENDED: &str = "Extended";
/// Alias for Start: the schema has no Resume value, so resuming a paused
/// tour sends Start on the wire.
pub const PRESET_TOUR_OPERATION_RESUME: &str = PRESET_TOUR_OPERATION_START;

/// One `tt:PresetTour` — a list of tour spots plus the read-only status
/// reported by the device.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PresetTour {
    pub token: String,
    pub name: String,
    pub status: PresetTourStatus,
    pub auto_start: bool,
    pub starting_condition: PresetTourStartingCondition,
    pub tour_spots: Vec<PresetTourSpot>,
}

/// Read-only runtime state of a preset tour.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PresetTourStatus {
    pub state: PresetTourState,
    pub current_tour_spot: Option<PresetTourSpot>,
}

/// How a tour repeats and in which direction it advances.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PresetTourStartingCondition {
    pub recurring_time: Option<i32>,
    pub recurring_duration: Duration,
    pub direction: PresetTourDirection,
    pub random_preset_order: bool,
}

/// One stop of a preset tour: a preset token, the home position or an
/// explicit PTZ vector, plus optional speed and stay time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PresetTourSpot {
    pub preset_detail: PresetTourPresetDetail,
    pub speed: Option<PtzSpeed>,
    pub stay_time: Duration,
}

/// The `tt:PTZPresetTourPresetDetail` choice. Set exactly one of
/// `preset_token`, `home` or `ptz_position`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PresetTourPresetDetail {
    pub preset_token: String,
    pub home: Option<bool>,
    pub ptz_position: Option<PtzVector>,
}

/// Inclusive min/max xs:duration (`tt:DurationRange`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DurationRange {
    pub min: Duration,
    pub max: Duration,
}

/// Supported preset-tour options (GetPresetTourOptions).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PresetTourOptions {
    pub auto_start: bool,
    pub starting_condition: PresetTourStartingConditionOptions,
    pub tour_spot: PresetTourSpotOptions,
}

/// Supported starting-condition options of a preset tour.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PresetTourStartingConditionOptions {
    pub recurring_time: Option<IntRange>,
    pub recurring_duration: Option<DurationRange>,
    pub directions: Vec<PresetTourDirection>,
}

/// Supported tour-spot options.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PresetTourSpotOptions {
    pub preset_detail: PresetTourPresetDetailOptions,
    pub stay_time: Option<DurationRange>,
}

/// Supported spot location types.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PresetTourPresetDetailOptions {
    pub preset_tokens: Vec<String>,
    pub home: Option<bool>,
    pub pan_tilt_position_space: Option<Space2DDescription>,
    pub zoom_position_space: Option<Space1DDescription>,
}

/// A 2D coordinate space description (`tt:Space2DDescription`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Space2DDescription {
    pub uri: String,
    pub x_range: Option<FloatRange>,
    pub y_range: Option<FloatRange>,
}

/// A 1D coordinate space description (`tt:Space1DDescription`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Space1DDescription {
    pub uri: String,
    pub x_range: Option<FloatRange>,
}

/// PTZ service capabilities.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PtzServiceCapabilities {
    pub e_flip: bool,
    pub reverse: bool,
    pub get_configuration: bool,
    pub set_configuration: bool,
    pub status_position: bool,
    pub move_status: bool,
    pub preset_status: bool,
}

// ---------------------------------------------------------------------------
// Request builders (pure — golden test targets)
// ---------------------------------------------------------------------------

fn vector2d_xml(name: &str, v: &Vector2D) -> String {
    let space = if v.space.is_empty() {
        String::new()
    } else {
        format!(" space=\"{}\"", esc(&v.space))
    };
    format!("<tt:{name} x=\"{}\" y=\"{}\"{space}></tt:{name}>", v.x, v.y)
}

fn vector1d_xml(name: &str, v: &Vector1D) -> String {
    let space = if v.space.is_empty() {
        String::new()
    } else {
        format!(" space=\"{}\"", esc(&v.space))
    };
    format!("<tt:{name} x=\"{}\"{space}></tt:{name}>", v.x)
}

fn speed_xml(v: &PtzSpeed) -> String {
    let mut inner = String::new();
    if let Some(pt) = &v.pan_tilt {
        inner.push_str(&vector2d_xml("PanTilt", pt));
    }
    if let Some(z) = &v.zoom {
        inner.push_str(&vector1d_xml("Zoom", z));
    }
    format!("<tptz:Velocity>{inner}</tptz:Velocity>")
}

fn vector_group_xml(tag: &str, v: &PtzVector) -> String {
    let mut inner = String::new();
    if let Some(pt) = &v.pan_tilt {
        inner.push_str(&vector2d_xml("PanTilt", pt));
    }
    if let Some(z) = &v.zoom {
        inner.push_str(&vector1d_xml("Zoom", z));
    }
    format!("<tptz:{tag}>{inner}</tptz:{tag}>")
}

fn tptz_action(action: &str) -> String {
    format!("<tptz:{action} xmlns:tptz=\"{PTZ_NS}\" xmlns:tt=\"{TT_NS}\"></tptz:{action}>")
}

fn tptz_action_with(action: &str, inner: &str) -> String {
    format!("<tptz:{action} xmlns:tptz=\"{PTZ_NS}\" xmlns:tt=\"{TT_NS}\">{inner}</tptz:{action}>")
}

/// xs:duration renderer for PTZ fields — byte-identical with the Go twin's
/// `ptz.formatXsDuration` (`PT1H`, `PT45S`, `PT0S`; sub-second truncates).
fn format_ptz_duration(d: Duration) -> String {
    if d.is_zero() {
        return "PT0S".to_string();
    }
    let secs = d.as_secs();
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;

    let mut out = String::from("PT");
    if h > 0 {
        out.push_str(&format!("{h}H"));
    }
    if m > 0 {
        out.push_str(&format!("{m}M"));
    }
    if s > 0 || out.len() == 2 {
        out.push_str(&format!("{s}S"));
    }
    out
}

/// Lenient xs:duration parser mirroring the Go twin's `ptz.parseXsDuration`
/// (`PT[hH][mM][s[.f]S]` and `PnD`). Unparseable or negative input yields
/// zero.
fn parse_ptz_duration(s: &str) -> Duration {
    let s = s.trim();
    if s.is_empty() {
        return Duration::ZERO;
    }

    let mut neg = false;
    let mut rest = s;
    if let Some(stripped) = rest.strip_prefix(['-', '+']) {
        neg = rest.starts_with('-');
        rest = stripped;
    }

    let mut total = Duration::ZERO;
    if rest.len() >= 2 && rest.starts_with('P') {
        if rest.as_bytes()[1] == b'T' {
            rest = &rest[2..];
        } else {
            // PnD: days only (Go twin returns immediately here).
            if let Some(end) = rest.find('D') {
                if end > 1 {
                    if let Ok(days) = rest[1..end].parse::<u64>() {
                        total = Duration::from_secs(days.saturating_mul(86_400));
                    }
                }
            }
            return if neg { Duration::ZERO } else { total };
        }
    }

    let mut num = String::new();
    let flush = |num: &mut String, total: &mut Duration, unit_secs: f64| {
        if num.is_empty() {
            return;
        }
        if let Ok(v) = num.parse::<f64>() {
            let secs = v * unit_secs;
            if secs.is_finite() && secs > 0.0 {
                *total = total.saturating_add(Duration::from_secs_f64(secs));
            }
        }
        num.clear();
    };

    for c in rest.chars() {
        match c {
            '0'..='9' | '.' => num.push(c),
            'H' => flush(&mut num, &mut total, 3600.0),
            'M' => flush(&mut num, &mut total, 60.0),
            'S' => flush(&mut num, &mut total, 1.0),
            'D' => flush(&mut num, &mut total, 86_400.0),
            _ => {}
        }
    }

    if neg {
        Duration::ZERO
    } else {
        total
    }
}

/// `tt:`-prefixed PanTilt/Zoom children for a PTZ vector (the schema-typed
/// children of `tt:PTZPosition`, `tt:Speed` and `tt:PTZPosition`).
fn ptz_vector_children_xml(v: &PtzVector) -> String {
    let mut inner = String::new();
    if let Some(pt) = &v.pan_tilt {
        inner.push_str(&vector2d_xml("PanTilt", pt));
    }
    if let Some(z) = &v.zoom {
        inner.push_str(&vector1d_xml("Zoom", z));
    }
    inner
}

fn preset_tour_preset_detail_xml(detail: &PresetTourPresetDetail) -> Result<String, ClientError> {
    let set = usize::from(!detail.preset_token.is_empty())
        + usize::from(detail.home.is_some())
        + usize::from(detail.ptz_position.is_some());
    if set != 1 {
        return Err(ClientError::InvalidArgument(format!(
            "preset detail must set exactly one of PresetToken, Home or PTZPosition (got {set})"
        )));
    }

    let mut out = String::new();
    if !detail.preset_token.is_empty() {
        out.push_str(&format!(
            "<tt:PresetToken>{}</tt:PresetToken>",
            esc(&detail.preset_token)
        ));
    } else if let Some(home) = detail.home {
        out.push_str(&format!("<tt:Home>{home}</tt:Home>"));
    } else if let Some(pos) = &detail.ptz_position {
        out.push_str(&format!(
            "<tt:PTZPosition>{}</tt:PTZPosition>",
            ptz_vector_children_xml(pos)
        ));
    }
    Ok(out)
}

/// Encode `tt:PresetTour` per `ModifyPresetTour` schema namespaces,
/// validating the token and each spot's preset-detail choice before any
/// wire exchange.
fn preset_tour_xml(tour: &PresetTour) -> Result<String, ClientError> {
    if tour.token.is_empty() {
        return Err(ClientError::InvalidArgument(
            "ModifyPresetTour: tour token is required".into(),
        ));
    }

    let mut inner = String::new();
    if !tour.name.is_empty() {
        inner.push_str(&format!("<tt:Name>{}</tt:Name>", esc(&tour.name)));
    }

    // Status is read-only; the schema still requires the element, so an
    // unset state is sent as Idle rather than an empty enum value.
    let state = if tour.status.state.is_empty() {
        PRESET_TOUR_STATE_IDLE
    } else {
        tour.status.state.as_str()
    };
    inner.push_str(&format!(
        "<tt:Status><tt:State>{}</tt:State></tt:Status>",
        esc(state)
    ));
    inner.push_str(&format!("<tt:AutoStart>{}</tt:AutoStart>", tour.auto_start));

    let random_attr = if tour.starting_condition.random_preset_order {
        " RandomPresetOrder=\"true\""
    } else {
        ""
    };
    let mut cond = String::new();
    if let Some(rt) = tour.starting_condition.recurring_time {
        cond.push_str(&format!("<tt:RecurringTime>{rt}</tt:RecurringTime>"));
    }
    if !tour.starting_condition.recurring_duration.is_zero() {
        cond.push_str(&format!(
            "<tt:RecurringDuration>{}</tt:RecurringDuration>",
            format_ptz_duration(tour.starting_condition.recurring_duration)
        ));
    }
    if !tour.starting_condition.direction.is_empty() {
        cond.push_str(&format!(
            "<tt:Direction>{}</tt:Direction>",
            esc(&tour.starting_condition.direction)
        ));
    }
    inner.push_str(&format!(
        "<tt:StartingCondition{random_attr}>{cond}</tt:StartingCondition>"
    ));

    for (i, spot) in tour.tour_spots.iter().enumerate() {
        let detail = preset_tour_preset_detail_xml(&spot.preset_detail).map_err(|e| match e {
            ClientError::InvalidArgument(msg) => {
                ClientError::InvalidArgument(format!("ModifyPresetTour: spot {i}: {msg}"))
            }
            other => other,
        })?;
        let mut spot_xml = format!("<tt:PresetDetail>{detail}</tt:PresetDetail>");
        if let Some(speed) = &spot.speed {
            spot_xml.push_str(&format!(
                "<tt:Speed>{}</tt:Speed>",
                ptz_vector_children_xml(speed)
            ));
        }
        if !spot.stay_time.is_zero() {
            spot_xml.push_str(&format!(
                "<tt:StayTime>{}</tt:StayTime>",
                format_ptz_duration(spot.stay_time)
            ));
        }
        inner.push_str(&format!("<tt:TourSpot>{spot_xml}</tt:TourSpot>"));
    }

    Ok(format!(
        "<tptz:PresetTour token=\"{}\">{inner}</tptz:PresetTour>",
        esc(&tour.token)
    ))
}

fn float_range_el(tag: &str, range: &Option<FloatRange>) -> String {
    match range {
        Some(r) => format!(
            "<tt:{tag}><Min>{}</Min><Max>{}</Max></tt:{tag}>",
            r.min, r.max
        ),
        None => String::new(),
    }
}

fn space2d_limits_xml(space: &Space2DDescription) -> String {
    format!(
        "<tt:URI>{}</tt:URI>{}{}",
        esc(&space.uri),
        float_range_el("XRange", &space.x_range),
        float_range_el("YRange", &space.y_range)
    )
}

fn space1d_limits_xml(space: &Space1DDescription) -> String {
    format!(
        "<tt:URI>{}</tt:URI>{}",
        esc(&space.uri),
        float_range_el("XRange", &space.x_range)
    )
}

/// `tt:PTZConfiguration` payload of `SetConfiguration` (the Go twin's
/// `ptzConfigurationOut` — schema-typed `tt:` children, plus the Go
/// serializer's unprefixed `<Min>`/`<Max>` inside range elements).
fn ptz_set_configuration_request(config: &PtzConfiguration, force_persistence: bool) -> String {
    let mut inner = format!(
        "<tptz:PTZConfiguration token=\"{}\"><tt:Name>{}</tt:Name><tt:UseCount>{}</tt:UseCount>\
         <tt:NodeToken>{}</tt:NodeToken>",
        esc(&config.token),
        esc(&config.name),
        config.use_count,
        esc(&config.node_token)
    );
    if config.default_ptz_speed.pan_tilt.is_some() || config.default_ptz_speed.zoom.is_some() {
        inner.push_str(&format!(
            "<tt:DefaultPTZSpeed>{}</tt:DefaultPTZSpeed>",
            ptz_vector_children_xml(&config.default_ptz_speed)
        ));
    }
    let timeout = parse_ptz_duration(&config.default_ptz_timeout);
    if !timeout.is_zero() {
        inner.push_str(&format!(
            "<tt:DefaultPTZTimeout>{}</tt:DefaultPTZTimeout>",
            format_ptz_duration(timeout)
        ));
    }
    let pan_tilt = config
        .pan_tilt_limits
        .as_ref()
        .and_then(|l| l.range.as_ref())
        .cloned()
        .or_else(|| {
            match (
                &config.pan_tilt_limits_x_range,
                &config.pan_tilt_limits_y_range,
            ) {
                (None, None) => None,
                (x, y) => Some(Space2DDescription {
                    uri: String::new(),
                    x_range: x.map(|(min, max)| FloatRange { min, max }),
                    y_range: y.map(|(min, max)| FloatRange { min, max }),
                }),
            }
        });
    if let Some(space) = &pan_tilt {
        inner.push_str(&format!(
            "<tt:PanTiltLimits><tt:Range>{}</tt:Range></tt:PanTiltLimits>",
            space2d_limits_xml(space)
        ));
    }
    let zoom = config
        .zoom_limits
        .as_ref()
        .and_then(|l| l.range.as_ref())
        .cloned()
        .or_else(|| {
            config
                .zoom_limits_x_range
                .map(|(min, max)| Space1DDescription {
                    uri: String::new(),
                    x_range: Some(FloatRange { min, max }),
                })
        });
    if let Some(space) = &zoom {
        inner.push_str(&format!(
            "<tt:ZoomLimits><tt:Range>{}</tt:Range></tt:ZoomLimits>",
            space1d_limits_xml(space)
        ));
    }
    inner.push_str("</tptz:PTZConfiguration>");
    format!(
        "<tptz:SetConfiguration xmlns:tptz=\"{PTZ_NS}\" xmlns:tt=\"{TT_NS}\">{inner}\
         <tptz:ForcePersistence>{force_persistence}</tptz:ForcePersistence></tptz:SetConfiguration>"
    )
}

// ---------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------

impl SoapClient {
    /// ContinuousMove: move at `velocity` until stopped or `timeout`
    /// (an ISO 8601 duration) elapses.
    pub async fn ptz_continuous_move(
        &self,
        profile_token: &str,
        velocity: &PtzSpeed,
        timeout: &str,
    ) -> Result<(), ClientError> {
        let mut inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken>",
            esc(profile_token)
        );
        inner.push_str(&speed_xml(velocity));
        if !timeout.is_empty() {
            inner.push_str(&format!("<tptz:Timeout>{}</tptz:Timeout>", esc(timeout)));
        }
        self.device_call(&tptz_action_with("ContinuousMove", &inner))
            .await?;
        Ok(())
    }

    /// AbsoluteMove: move to `position` (optionally at `speed`).
    pub async fn ptz_absolute_move(
        &self,
        profile_token: &str,
        position: &PtzVector,
        speed: Option<&PtzSpeed>,
    ) -> Result<(), ClientError> {
        let mut inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken>",
            esc(profile_token)
        );
        inner.push_str(&vector_group_xml("Position", position));
        if let Some(speed) = speed {
            inner.push_str(&speed_xml(speed));
        }
        self.device_call(&tptz_action_with("AbsoluteMove", &inner))
            .await?;
        Ok(())
    }

    /// RelativeMove: move by `translation` (optionally at `speed`).
    pub async fn ptz_relative_move(
        &self,
        profile_token: &str,
        translation: &PtzVector,
        speed: Option<&PtzSpeed>,
    ) -> Result<(), ClientError> {
        let mut inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken>",
            esc(profile_token)
        );
        inner.push_str(&vector_group_xml("Translation", translation));
        if let Some(speed) = speed {
            inner.push_str(&speed_xml(speed));
        }
        self.device_call(&tptz_action_with("RelativeMove", &inner))
            .await?;
        Ok(())
    }

    /// Stop the movement axes (pass false to keep an axis moving).
    pub async fn ptz_stop(
        &self,
        profile_token: &str,
        pan_tilt: bool,
        zoom: bool,
    ) -> Result<(), ClientError> {
        let inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PanTilt>{}</tptz:PanTilt><tptz:Zoom>{}</tptz:Zoom>",
            esc(profile_token), pan_tilt, zoom
        );
        self.device_call(&tptz_action_with("Stop", &inner)).await?;
        Ok(())
    }

    /// One PTZ status snapshot.
    pub async fn ptz_get_status(&self, profile_token: &str) -> Result<PtzStatus, ClientError> {
        let inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken>",
            esc(profile_token)
        );
        let resp = self
            .device_call(&tptz_action_with("GetStatus", &inner))
            .await?;
        parse_ptz_status(&resp)
    }

    /// The profile's named presets.
    pub async fn ptz_get_presets(
        &self,
        profile_token: &str,
    ) -> Result<Vec<PtzPreset>, ClientError> {
        let inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken>",
            esc(profile_token)
        );
        let resp = self
            .device_call(&tptz_action_with("GetPresets", &inner))
            .await?;
        parse_ptz_presets(&resp)
    }

    /// Goto a preset.
    pub async fn ptz_goto_preset(
        &self,
        profile_token: &str,
        preset_token: &str,
        speed: Option<&PtzSpeed>,
    ) -> Result<(), ClientError> {
        let mut inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PresetToken>{}</tptz:PresetToken>",
            esc(profile_token),
            esc(preset_token)
        );
        if let Some(speed) = speed {
            inner.push_str(&speed_xml(speed));
        }
        self.device_call(&tptz_action_with("GotoPreset", &inner))
            .await?;
        Ok(())
    }

    /// Create (empty preset_token) or update a preset; returns the preset
    /// token the device assigned.
    pub async fn ptz_set_preset(
        &self,
        profile_token: &str,
        preset_name: &str,
        preset_token: &str,
    ) -> Result<String, ClientError> {
        let mut inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken>",
            esc(profile_token)
        );
        if !preset_name.is_empty() {
            inner.push_str(&format!(
                "<tptz:PresetName>{}</tptz:PresetName>",
                esc(preset_name)
            ));
        }
        if !preset_token.is_empty() {
            inner.push_str(&format!(
                "<tptz:PresetToken>{}</tptz:PresetToken>",
                esc(preset_token)
            ));
        }
        let resp = self
            .device_call(&tptz_action_with("SetPreset", &inner))
            .await?;
        let mut token = String::new();
        walk_local(&resp, "SetPresetResponse", |step| {
            if let Step::Text { path, text } = step {
                if tail_is(path, &["SetPresetResponse", "PresetToken"]) {
                    token = text.to_string();
                }
            }
            Ok(())
        })?;
        Ok(token)
    }

    /// Remove a preset.
    pub async fn ptz_remove_preset(
        &self,
        profile_token: &str,
        preset_token: &str,
    ) -> Result<(), ClientError> {
        let inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PresetToken>{}</tptz:PresetToken>",
            esc(profile_token),
            esc(preset_token)
        );
        self.device_call(&tptz_action_with("RemovePreset", &inner))
            .await?;
        Ok(())
    }

    /// Goto the profile's home position.
    pub async fn ptz_goto_home_position(
        &self,
        profile_token: &str,
        speed: Option<&PtzSpeed>,
    ) -> Result<(), ClientError> {
        let mut inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken>",
            esc(profile_token)
        );
        if let Some(speed) = speed {
            inner.push_str(&speed_xml(speed));
        }
        self.device_call(&tptz_action_with("GotoHomePosition", &inner))
            .await?;
        Ok(())
    }

    /// Set the current position as the home position.
    pub async fn ptz_set_home_position(&self, profile_token: &str) -> Result<(), ClientError> {
        let inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken>",
            esc(profile_token)
        );
        self.device_call(&tptz_action_with("SetHomePosition", &inner))
            .await?;
        Ok(())
    }

    /// List the preset tours configured for a media profile. Devices
    /// without PresetTour support answer with a SOAP fault; callers should
    /// fall back to preset-recall orchestration.
    pub async fn ptz_get_preset_tours(
        &self,
        profile_token: &str,
    ) -> Result<Vec<PresetTour>, ClientError> {
        let inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken>",
            esc(profile_token)
        );
        let resp = self
            .device_call(&tptz_action_with("GetPresetTours", &inner))
            .await?;
        parse_preset_tours(&resp)
    }

    /// One preset tour including its runtime status.
    pub async fn ptz_get_preset_tour(
        &self,
        profile_token: &str,
        tour_token: &str,
    ) -> Result<PresetTour, ClientError> {
        let inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PresetTourToken>{}</tptz:PresetTourToken>",
            esc(profile_token),
            esc(tour_token)
        );
        let resp = self
            .device_call(&tptz_action_with("GetPresetTour", &inner))
            .await?;
        parse_preset_tour(&resp)
    }

    /// Supported preset-tour options for a profile. An empty `tour_token`
    /// queries defaults for a new tour (the element is omitted).
    pub async fn ptz_get_preset_tour_options(
        &self,
        profile_token: &str,
        tour_token: &str,
    ) -> Result<PresetTourOptions, ClientError> {
        let mut inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken>",
            esc(profile_token)
        );
        if !tour_token.is_empty() {
            inner.push_str(&format!(
                "<tptz:PresetTourToken>{}</tptz:PresetTourToken>",
                esc(tour_token)
            ));
        }
        let resp = self
            .device_call(&tptz_action_with("GetPresetTourOptions", &inner))
            .await?;
        parse_preset_tour_options(&resp)
    }

    /// Create an empty preset tour on the profile and return its token.
    pub async fn ptz_create_preset_tour(&self, profile_token: &str) -> Result<String, ClientError> {
        let inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken>",
            esc(profile_token)
        );
        let resp = self
            .device_call(&tptz_action_with("CreatePresetTour", &inner))
            .await?;
        let root = parse_xml_tree(&resp)?;
        let response = find_desc(&root, "CreatePresetTourResponse")
            .ok_or_else(|| ClientError::Parse("no CreatePresetTourResponse in response".into()))?;
        Ok(response.child_text("PresetTourToken").unwrap_or_default())
    }

    /// Replace a tour's name, starting condition and spots. The tour token
    /// identifies the tour; status is read-only on the device.
    pub async fn ptz_modify_preset_tour(
        &self,
        profile_token: &str,
        tour: &PresetTour,
    ) -> Result<(), ClientError> {
        let tour_xml = preset_tour_xml(tour)?;
        let inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken>{tour_xml}",
            esc(profile_token)
        );
        self.device_call(&tptz_action_with("ModifyPresetTour", &inner))
            .await?;
        Ok(())
    }

    /// Start, stop or pause a preset tour.
    pub async fn ptz_operate_preset_tour(
        &self,
        profile_token: &str,
        tour_token: &str,
        operation: &str,
    ) -> Result<(), ClientError> {
        if operation.is_empty() {
            return Err(ClientError::InvalidArgument(
                "OperatePresetTour: operation is required".into(),
            ));
        }
        let inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PresetTourToken>{}</tptz:PresetTourToken><tptz:Operation>{}</tptz:Operation>",
            esc(profile_token),
            esc(tour_token),
            esc(operation)
        );
        self.device_call(&tptz_action_with("OperatePresetTour", &inner))
            .await?;
        Ok(())
    }

    /// Delete a preset tour from the profile.
    pub async fn ptz_remove_preset_tour(
        &self,
        profile_token: &str,
        tour_token: &str,
    ) -> Result<(), ClientError> {
        let inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PresetTourToken>{}</tptz:PresetTourToken>",
            esc(profile_token),
            esc(tour_token)
        );
        self.device_call(&tptz_action_with("RemovePresetTour", &inner))
            .await?;
        Ok(())
    }

    /// One configuration by token.
    pub async fn ptz_get_configuration(
        &self,
        configuration_token: &str,
    ) -> Result<PtzConfiguration, ClientError> {
        let inner = format!(
            "<tptz:PTZConfigurationToken>{}</tptz:PTZConfigurationToken>",
            esc(configuration_token)
        );
        let resp = self
            .device_call(&tptz_action_with("GetConfiguration", &inner))
            .await?;
        let mut configs = parse_ptz_configurations_body(&resp, "GetConfigurationResponse")?;
        configs
            .pop()
            .ok_or_else(|| ClientError::Parse("no PTZConfiguration in response".into()))
    }

    /// Every configuration.
    pub async fn ptz_get_configurations(&self) -> Result<Vec<PtzConfiguration>, ClientError> {
        let resp = self.device_call(&tptz_action("GetConfigurations")).await?;
        parse_ptz_configurations_body(&resp, "GetConfigurationsResponse")
    }

    /// The valid coordinate spaces and timeout range for one configuration.
    pub async fn ptz_get_configuration_options(
        &self,
        configuration_token: &str,
    ) -> Result<PtzConfigurationOptions, ClientError> {
        let inner = format!(
            "<tptz:PTZConfigurationToken>{}</tptz:PTZConfigurationToken>",
            esc(configuration_token)
        );
        let resp = self
            .device_call(&tptz_action_with("GetConfigurationOptions", &inner))
            .await?;
        parse_ptz_configuration_options(&resp)
    }

    /// Push a modified PTZ configuration back to the device;
    /// `force_persistence` asks the device to keep it across reboots.
    pub async fn ptz_set_configuration(
        &self,
        configuration: &PtzConfiguration,
        force_persistence: bool,
    ) -> Result<(), ClientError> {
        self.device_call(&ptz_set_configuration_request(
            configuration,
            force_persistence,
        ))
        .await?;
        Ok(())
    }

    /// The movement node list.
    pub async fn ptz_get_nodes(&self) -> Result<Vec<PtzNode>, ClientError> {
        let resp = self.device_call(&tptz_action("GetNodes")).await?;
        parse_ptz_nodes(&resp)
    }

    /// Fire an auxiliary command (wipers, heaters, …); returns the
    /// device's answer payload.
    pub async fn ptz_send_auxiliary_command(
        &self,
        profile_token: &str,
        aux_data: &str,
    ) -> Result<String, ClientError> {
        let inner = format!(
            "<tptz:ProfileToken>{}</tptz:ProfileToken><tptz:AuxiliaryData>{}</tptz:AuxiliaryData>",
            esc(profile_token),
            esc(aux_data)
        );
        let resp = self
            .device_call(&tptz_action_with("SendAuxiliaryCommand", &inner))
            .await?;
        let mut out = String::new();
        walk_local(&resp, "SendAuxiliaryCommandResponse", |step| {
            if let Step::Text { path, text } = step {
                if tail_is(path, &["SendAuxiliaryCommandResponse", "AuxiliaryData"]) {
                    out = text.to_string();
                }
            }
            Ok(())
        })?;
        Ok(out)
    }

    /// PTZ service capabilities.
    pub async fn ptz_get_service_capabilities(
        &self,
    ) -> Result<PtzServiceCapabilities, ClientError> {
        let resp = self
            .device_call(&tptz_action("GetServiceCapabilities"))
            .await?;
        let mut caps = PtzServiceCapabilities::default();
        walk_local(&resp, "GetServiceCapabilitiesResponse", |step| {
            match step {
                Step::Start { path, attrs }
                    if tail_is(path, &["GetServiceCapabilitiesResponse", "Capabilities"]) =>
                {
                    caps.e_flip = attr_get(attrs, "EFlip").map(xml_bool).unwrap_or(false);
                    caps.reverse = attr_get(attrs, "Reverse").map(xml_bool).unwrap_or(false);
                    caps.get_configuration = attr_get(attrs, "GetConfiguration")
                        .map(xml_bool)
                        .unwrap_or(false);
                    caps.set_configuration = attr_get(attrs, "SetConfiguration")
                        .map(xml_bool)
                        .unwrap_or(false);
                }
                Step::Start { path, attrs }
                    if tail_is(
                        path,
                        &["GetServiceCapabilitiesResponse", "Capabilities", "Status"],
                    ) =>
                {
                    caps.status_position = attr_get(attrs, "PositionStatus")
                        .map(xml_bool)
                        .unwrap_or(false);
                    caps.move_status = attr_get(attrs, "MoveStatus").map(xml_bool).unwrap_or(false);
                }
                Step::Start { path, attrs }
                    if tail_is(
                        path,
                        &[
                            "GetServiceCapabilitiesResponse",
                            "Capabilities",
                            "Presets",
                            "Status",
                        ],
                    ) =>
                {
                    caps.preset_status =
                        attr_get(attrs, "GetStatus").map(xml_bool).unwrap_or(false);
                }
                _ => {}
            }
            Ok(())
        })?;
        Ok(caps)
    }
}

// ---------------------------------------------------------------------------
// Response decode
// ---------------------------------------------------------------------------

fn parse_ptz_status(resp: &str) -> Result<PtzStatus, ClientError> {
    let mut status = PtzStatus::default();

    walk_local(resp, "GetStatusResponse", |step| match step {
        Step::Start { path, attrs } => {
            match path.last().map(String::as_str).unwrap_or("") {
                "PanTilt" if tail_is(path, &["PTZStatus", "Position", "PanTilt"]) => {
                    status.position.pan_tilt = Some(Vector2D {
                        x: attr_get(attrs, "x")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0.0),
                        y: attr_get(attrs, "y")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0.0),
                        space: attr_get(attrs, "space").unwrap_or("").to_string(),
                    });
                }
                "Zoom" if tail_is(path, &["PTZStatus", "Position", "Zoom"]) => {
                    status.position.zoom = Some(Vector1D {
                        x: attr_get(attrs, "x")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0.0),
                        space: attr_get(attrs, "space").unwrap_or("").to_string(),
                    });
                }
                _ => {}
            }
            Ok(())
        }
        Step::Text { path, text } => {
            match path.last().map(String::as_str).unwrap_or("") {
                "PanTilt" if tail_is(path, &["PTZStatus", "MoveStatus", "PanTilt"]) => {
                    status
                        .move_status
                        .get_or_insert_with(MoveStatus::default)
                        .pan_tilt = text.to_string();
                }
                "Zoom" if tail_is(path, &["PTZStatus", "MoveStatus", "Zoom"]) => {
                    status
                        .move_status
                        .get_or_insert_with(MoveStatus::default)
                        .zoom = text.to_string();
                }
                "Error" => status.error = text.to_string(),
                "UtcTime" | "UTCTime" => status.utc_time = text.to_string(),
                _ => {}
            }
            Ok(())
        }
        _ => Ok(()),
    })?;
    Ok(status)
}

fn parse_ptz_presets(resp: &str) -> Result<Vec<PtzPreset>, ClientError> {
    let mut out: Vec<PtzPreset> = Vec::new();
    walk_local(resp, "GetPresetsResponse", |step| {
        match step {
            Step::Start { path, attrs } if tail_is(path, &["GetPresetsResponse", "Preset"]) => {
                out.push(PtzPreset {
                    token: attr_get(attrs, "token").unwrap_or("").to_string(),
                    name: String::new(),
                });
            }
            Step::Text { path, text }
                if tail_is(path, &["GetPresetsResponse", "Preset", "Name"]) =>
            {
                if let Some(last) = out.last_mut() {
                    last.name = text.to_string();
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(out)
}

fn parse_ptz_configurations_body(
    resp: &str,
    root: &str,
) -> Result<Vec<PtzConfiguration>, ClientError> {
    let mut out: Vec<PtzConfiguration> = Vec::new();
    let mut x_range: Vec<f64> = Vec::new();
    let mut y_range: Vec<f64> = Vec::new();
    let mut in_pan_tilt_limits = false;
    let mut in_zoom_limits = false;
    let mut range_uri = String::new();

    walk_local(resp, root, |step| match step {
        Step::Start { path, attrs } => {
            match path.last().map(String::as_str).unwrap_or("") {
                "PTZConfiguration" => {
                    out.push(PtzConfiguration {
                        token: attr_get(attrs, "token").unwrap_or("").to_string(),
                        ..PtzConfiguration::default()
                    });
                }
                "PanTiltLimits" => {
                    in_pan_tilt_limits = true;
                    range_uri.clear();
                    x_range.clear();
                    y_range.clear();
                }
                "ZoomLimits" => {
                    in_zoom_limits = true;
                    range_uri.clear();
                    x_range.clear();
                }
                "DefaultPTZSpeed" | "Range" | "XRange" | "YRange" | "Extension" => {}
                _ => {}
            }
            if tail_is(path, &["PTZConfiguration", "DefaultPTZSpeed", "PanTilt"]) {
                if let Some(cfg) = out.last_mut() {
                    cfg.default_ptz_speed.pan_tilt = Some(Vector2D {
                        x: attr_get(attrs, "x")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0.0),
                        y: attr_get(attrs, "y")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0.0),
                        space: attr_get(attrs, "space").unwrap_or("").to_string(),
                    });
                }
            } else if tail_is(path, &["PTZConfiguration", "DefaultPTZSpeed", "Zoom"]) {
                if let Some(cfg) = out.last_mut() {
                    cfg.default_ptz_speed.zoom = Some(Vector1D {
                        x: attr_get(attrs, "x")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0.0),
                        space: attr_get(attrs, "space").unwrap_or("").to_string(),
                    });
                }
            }
            Ok(())
        }
        Step::Text { path, text } => {
            let last = path.last().map(String::as_str).unwrap_or("");
            let parent = path.iter().rev().nth(1).map(String::as_str).unwrap_or("");
            if parent == "PTZConfiguration" {
                if let Some(cfg) = out.last_mut() {
                    match last {
                        "Name" => cfg.name = text.to_string(),
                        "UseCount" => cfg.use_count = xml_int(text),
                        "NodeToken" => cfg.node_token = text.to_string(),
                        "DefaultAbsolutePantiltPositionSpace" => {
                            cfg.default_absolute_pantilt_position_space = text.to_string()
                        }
                        "DefaultAbsoluteZoomPositionSpace" => {
                            cfg.default_absolute_zoom_position_space = text.to_string()
                        }
                        "DefaultRelativePanTiltTranslationSpace" => {
                            cfg.default_relative_pantilt_translation_space = text.to_string()
                        }
                        "DefaultRelativeZoomTranslationSpace" => {
                            cfg.default_relative_zoom_translation_space = text.to_string()
                        }
                        "DefaultContinuousPanTiltVelocitySpace" => {
                            cfg.default_continuous_pantilt_velocity_space = text.to_string()
                        }
                        "DefaultContinuousZoomVelocitySpace" => {
                            cfg.default_continuous_zoom_velocity_space = text.to_string()
                        }
                        "DefaultPTZTimeout" => cfg.default_ptz_timeout = text.to_string(),
                        _ => {}
                    }
                }
            } else if parent == "Range" && last == "URI" {
                range_uri = text.to_string();
            } else if parent == "XRange" {
                x_range.push(xml_float(text));
                if x_range.len() == 2 {
                    if let Some(cfg) = out.last_mut() {
                        let xr = (x_range[0], x_range[1]);
                        if in_pan_tilt_limits {
                            cfg.pan_tilt_limits_x_range = Some(xr);
                            let range = cfg
                                .pan_tilt_limits
                                .take()
                                .and_then(|l| l.range)
                                .unwrap_or_default();
                            cfg.pan_tilt_limits = Some(PanTiltLimits {
                                range: Some(Space2DDescription {
                                    uri: range_uri.clone(),
                                    x_range: Some(FloatRange {
                                        min: xr.0,
                                        max: xr.1,
                                    }),
                                    y_range: range.y_range.or_else(|| {
                                        cfg.pan_tilt_limits_y_range
                                            .map(|(min, max)| FloatRange { min, max })
                                    }),
                                }),
                            });
                        } else if in_zoom_limits {
                            cfg.zoom_limits_x_range = Some(xr);
                            cfg.zoom_limits = Some(ZoomLimits {
                                range: Some(Space1DDescription {
                                    uri: range_uri.clone(),
                                    x_range: Some(FloatRange {
                                        min: xr.0,
                                        max: xr.1,
                                    }),
                                }),
                            });
                        }
                    }
                    x_range.clear();
                }
            } else if parent == "YRange" && in_pan_tilt_limits {
                y_range.push(xml_float(text));
                if y_range.len() == 2 {
                    if let Some(cfg) = out.last_mut() {
                        let yr = (y_range[0], y_range[1]);
                        cfg.pan_tilt_limits_y_range = Some(yr);
                        let range = cfg
                            .pan_tilt_limits
                            .take()
                            .and_then(|l| l.range)
                            .unwrap_or_default();
                        cfg.pan_tilt_limits = Some(PanTiltLimits {
                            range: Some(Space2DDescription {
                                uri: range_uri.clone(),
                                x_range: range.x_range.or_else(|| {
                                    cfg.pan_tilt_limits_x_range
                                        .map(|(min, max)| FloatRange { min, max })
                                }),
                                y_range: Some(FloatRange {
                                    min: yr.0,
                                    max: yr.1,
                                }),
                            }),
                        });
                    }
                    y_range.clear();
                }
            }
            Ok(())
        }
        Step::End { path } => {
            match path.last().map(String::as_str) {
                Some("PanTiltLimits") => in_pan_tilt_limits = false,
                Some("ZoomLimits") => in_zoom_limits = false,
                _ => {}
            }
            Ok(())
        }
    })?;
    Ok(out)
}

fn parse_ptz_configuration_options(resp: &str) -> Result<PtzConfigurationOptions, ClientError> {
    let root = parse_xml_tree(resp)?;
    let response = find_desc(&root, "GetConfigurationOptionsResponse").ok_or_else(|| {
        ClientError::Parse("no GetConfigurationOptionsResponse in response".into())
    })?;
    let Some(options) = response
        .find("PTZConfigurationOptions")
        .or_else(|| response.find("Options"))
    else {
        return Ok(PtzConfigurationOptions::default());
    };
    let mut out = PtzConfigurationOptions {
        ptz_timeout: options
            .child_text("PTZTimeout")
            .map(|t| parse_ptz_duration(&t))
            .unwrap_or_default(),
        ..PtzConfigurationOptions::default()
    };
    if let Some(spaces) = options.find("Spaces") {
        out.spaces.absolute_pan_tilt_position_space = spaces
            .find_all("AbsolutePanTiltPositionSpace")
            .iter()
            .map(|e| parse_space2d(e))
            .collect();
        out.spaces.absolute_zoom_position_space = spaces
            .find_all("AbsoluteZoomPositionSpace")
            .iter()
            .map(|e| parse_space1d(e))
            .collect();
        out.spaces.relative_pan_tilt_translation_space = spaces
            .find_all("RelativePanTiltTranslationSpace")
            .iter()
            .map(|e| parse_space2d(e))
            .collect();
        out.spaces.relative_zoom_translation_space = spaces
            .find_all("RelativeZoomTranslationSpace")
            .iter()
            .map(|e| parse_space1d(e))
            .collect();
        out.spaces.continuous_pan_tilt_velocity_space = spaces
            .find_all("ContinuousPanTiltVelocitySpace")
            .iter()
            .map(|e| parse_space2d(e))
            .collect();
        out.spaces.continuous_zoom_velocity_space = spaces
            .find_all("ContinuousZoomVelocitySpace")
            .iter()
            .map(|e| parse_space1d(e))
            .collect();
    }
    Ok(out)
}

fn parse_ptz_vector_el(el: &XmlElem) -> PtzVector {
    let mut out = PtzVector::default();
    if let Some(pt) = el.find("PanTilt") {
        out.pan_tilt = Some(Vector2D {
            x: pt.attr("x").map(xml_float).unwrap_or(0.0),
            y: pt.attr("y").map(xml_float).unwrap_or(0.0),
            space: pt.attr("space").unwrap_or("").to_string(),
        });
    }
    if let Some(z) = el.find("Zoom") {
        out.zoom = Some(Vector1D {
            x: z.attr("x").map(xml_float).unwrap_or(0.0),
            space: z.attr("space").unwrap_or("").to_string(),
        });
    }
    out
}

fn parse_preset_tour_spot(el: &XmlElem) -> PresetTourSpot {
    let preset_detail = el
        .find("PresetDetail")
        .map(|detail| PresetTourPresetDetail {
            preset_token: detail.child_text("PresetToken").unwrap_or_default(),
            home: detail.find("Home").map(|home| xml_bool(&home.text)),
            ptz_position: detail.find("PTZPosition").map(parse_ptz_vector_el),
        })
        .unwrap_or_default();
    PresetTourSpot {
        preset_detail,
        speed: el.find("Speed").map(parse_ptz_vector_el),
        stay_time: el
            .child_text("StayTime")
            .map(|t| parse_ptz_duration(&t))
            .unwrap_or_default(),
    }
}

fn parse_preset_tour_el(el: &XmlElem) -> PresetTour {
    let status = el
        .find("Status")
        .map(|st| PresetTourStatus {
            state: st.child_text("State").unwrap_or_default(),
            current_tour_spot: st.find("CurrentTourSpot").map(parse_preset_tour_spot),
        })
        .unwrap_or_default();
    let starting_condition = el
        .find("StartingCondition")
        .map(|sc| PresetTourStartingCondition {
            recurring_time: sc
                .child_text("RecurringTime")
                .and_then(|t| t.trim().parse::<i32>().ok()),
            recurring_duration: sc
                .child_text("RecurringDuration")
                .map(|t| parse_ptz_duration(&t))
                .unwrap_or_default(),
            direction: sc.child_text("Direction").unwrap_or_default(),
            random_preset_order: sc.attr("RandomPresetOrder").map(xml_bool).unwrap_or(false),
        })
        .unwrap_or_default();

    PresetTour {
        token: el.attr("token").unwrap_or("").to_string(),
        name: el.child_text("Name").unwrap_or_default(),
        status,
        auto_start: el
            .child_text("AutoStart")
            .map(|t| xml_bool(&t))
            .unwrap_or(false),
        starting_condition,
        tour_spots: el
            .children
            .iter()
            .filter(|c| c.name == "TourSpot")
            .map(parse_preset_tour_spot)
            .collect(),
    }
}

fn parse_preset_tours(resp: &str) -> Result<Vec<PresetTour>, ClientError> {
    let root = parse_xml_tree(resp)?;
    let response = find_desc(&root, "GetPresetToursResponse")
        .ok_or_else(|| ClientError::Parse("no GetPresetToursResponse in response".into()))?;
    Ok(response
        .children
        .iter()
        .filter(|c| c.name == "PresetTour")
        .map(parse_preset_tour_el)
        .collect())
}

fn parse_preset_tour(resp: &str) -> Result<PresetTour, ClientError> {
    let root = parse_xml_tree(resp)?;
    let response = find_desc(&root, "GetPresetTourResponse")
        .ok_or_else(|| ClientError::Parse("no GetPresetTourResponse in response".into()))?;
    let tour = response
        .find("PresetTour")
        .ok_or_else(|| ClientError::Parse("no PresetTour in response".into()))?;
    Ok(parse_preset_tour_el(tour))
}

fn parse_float_range(el: &XmlElem) -> FloatRange {
    FloatRange {
        min: el.child_text("Min").map(|t| xml_float(&t)).unwrap_or(0.0),
        max: el.child_text("Max").map(|t| xml_float(&t)).unwrap_or(0.0),
    }
}

fn parse_int_range(el: &XmlElem) -> IntRange {
    IntRange {
        min: el
            .child_text("Min")
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or(0),
        max: el
            .child_text("Max")
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or(0),
    }
}

fn parse_duration_range(el: &XmlElem) -> DurationRange {
    DurationRange {
        min: el
            .child_text("Min")
            .map(|t| parse_ptz_duration(&t))
            .unwrap_or_default(),
        max: el
            .child_text("Max")
            .map(|t| parse_ptz_duration(&t))
            .unwrap_or_default(),
    }
}

fn parse_space2d(el: &XmlElem) -> Space2DDescription {
    Space2DDescription {
        uri: el.child_text("URI").unwrap_or_default(),
        x_range: el.find("XRange").map(parse_float_range),
        y_range: el.find("YRange").map(parse_float_range),
    }
}

fn parse_space1d(el: &XmlElem) -> Space1DDescription {
    Space1DDescription {
        uri: el.child_text("URI").unwrap_or_default(),
        x_range: el.find("XRange").map(parse_float_range),
    }
}

fn parse_preset_tour_options(resp: &str) -> Result<PresetTourOptions, ClientError> {
    let root = parse_xml_tree(resp)?;
    let response = find_desc(&root, "GetPresetTourOptionsResponse")
        .ok_or_else(|| ClientError::Parse("no GetPresetTourOptionsResponse in response".into()))?;
    let Some(options) = response.find("Options") else {
        return Ok(PresetTourOptions::default());
    };

    let mut out = PresetTourOptions {
        auto_start: options
            .child_text("AutoStart")
            .map(|t| xml_bool(&t))
            .unwrap_or(false),
        ..PresetTourOptions::default()
    };
    if let Some(sc) = options.find("StartingCondition") {
        out.starting_condition.recurring_time = sc.find("RecurringTime").map(parse_int_range);
        out.starting_condition.recurring_duration =
            sc.find("RecurringDuration").map(parse_duration_range);
        out.starting_condition.directions = sc
            .children
            .iter()
            .filter(|c| c.name == "Direction")
            .map(|c| c.text.clone())
            .collect();
    }
    if let Some(ts) = options.find("TourSpot") {
        if let Some(pd) = ts.find("PresetDetail") {
            out.tour_spot.preset_detail.preset_tokens = pd
                .children
                .iter()
                .filter(|c| c.name == "PresetToken")
                .map(|c| c.text.clone())
                .collect();
            out.tour_spot.preset_detail.home = pd.find("Home").map(|c| xml_bool(&c.text));
            out.tour_spot.preset_detail.pan_tilt_position_space =
                pd.find("PanTiltPositionSpace").map(parse_space2d);
            out.tour_spot.preset_detail.zoom_position_space =
                pd.find("ZoomPositionSpace").map(parse_space1d);
        }
        out.tour_spot.stay_time = ts.find("StayTime").map(parse_duration_range);
    }
    Ok(out)
}

fn parse_ptz_nodes(resp: &str) -> Result<Vec<PtzNode>, ClientError> {
    let mut out: Vec<PtzNode> = Vec::new();
    let mut x_range: Vec<f64> = Vec::new();
    let mut y_range: Vec<f64> = Vec::new();
    let mut in_pan_tilt_limits = false;
    let mut in_zoom_limits = false;

    walk_local(resp, "GetNodesResponse", |step| match step {
        Step::Start { path, attrs } => {
            match path.last().map(String::as_str).unwrap_or("") {
                "PTZNode" => {
                    out.push(PtzNode {
                        token: attr_get(attrs, "token").unwrap_or("").to_string(),
                        ..PtzNode::default()
                    });
                }
                "PanTiltLimits" => {
                    in_pan_tilt_limits = true;
                    x_range.clear();
                    y_range.clear();
                }
                "ZoomLimits" => {
                    in_zoom_limits = true;
                    x_range.clear();
                }
                "SupportedPresetTour"
                    if tail_is(path, &["PTZNode", "Extension", "SupportedPresetTour"]) =>
                {
                    if let Some(node) = out.last_mut() {
                        node.supported_preset_tour = Some(PtzPresetTourSupported::default());
                    }
                }
                _ => {}
            }
            Ok(())
        }
        Step::Text { path, text } => {
            let last = path.last().map(String::as_str).unwrap_or("");
            let parent = path.iter().rev().nth(1).map(String::as_str).unwrap_or("");
            let Some(node) = out.last_mut() else {
                return Ok(());
            };
            match (parent, last) {
                ("PTZNode", "Name") => node.name = text.to_string(),
                ("PTZNode", "MaximumNumberOfPresets") => {
                    node.maximum_number_of_presets = xml_int(text)
                }
                ("PTZNode", "HomeSupported") => node.home_supported = xml_bool(text),
                ("PTZNode", "Auxiliary") => node.auxiliary = xml_bool(text),
                ("SupportedPresetTour", "MaximumNumberOfPresetTours") => {
                    if let Some(sup) = node.supported_preset_tour.as_mut() {
                        sup.maximum_number_of_preset_tours = xml_int(text);
                    }
                }
                ("SupportedPresetTour", "PTZPresetTourOperation") => {
                    if let Some(sup) = node.supported_preset_tour.as_mut() {
                        sup.operations.push(text.to_string());
                    }
                }
                (_, "URI") if path.iter().any(|p| p == "PanTiltSpaces") => {
                    node.supported_pantilt_spaces.push(text.to_string())
                }
                (_, "URI") if path.iter().any(|p| p == "ZoomSpaces") => {
                    node.supported_zoom_spaces.push(text.to_string())
                }
                ("XRange", "Min") | ("XRange", "Max") => {
                    x_range.push(xml_float(text));
                    if x_range.len() == 2 {
                        if in_pan_tilt_limits {
                            node.pan_tilt_limits = Some((
                                x_range[0],
                                y_range.first().copied().unwrap_or(0.0),
                                x_range[1],
                                y_range.get(1).copied().unwrap_or(0.0),
                            ));
                        } else if in_zoom_limits {
                            node.zoom_limits = Some((x_range[0], x_range[1]));
                        }
                        if !in_pan_tilt_limits || y_range.len() == 2 {
                            x_range.clear();
                        }
                    }
                }
                ("YRange", "Min") | ("YRange", "Max") if in_pan_tilt_limits => {
                    y_range.push(xml_float(text));
                    if y_range.len() == 2 && x_range.len() == 2 {
                        node.pan_tilt_limits =
                            Some((x_range[0], y_range[0], x_range[1], y_range[1]));
                        x_range.clear();
                        y_range.clear();
                    }
                }
                _ => {}
            }
            Ok(())
        }
        Step::End { path } => {
            match path.last().map(String::as_str).unwrap_or("") {
                "PanTiltLimits" => in_pan_tilt_limits = false,
                "ZoomLimits" => in_zoom_limits = false,
                _ => {}
            }
            Ok(())
        }
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_goldens() {
        assert_eq!(
            tptz_action("GetConfigurations"),
            "<tptz:GetConfigurations xmlns:tptz=\"http://www.onvif.org/ver20/ptz/wsdl\" xmlns:tt=\"http://www.onvif.org/ver10/schema\"></tptz:GetConfigurations>"
        );

        let velocity = PtzSpeed {
            pan_tilt: Some(Vector2D {
                x: 0.5,
                y: -0.5,
                space: String::new(),
            }),
            zoom: Some(Vector1D {
                x: 0.1,
                space: String::new(),
            }),
        };
        assert_eq!(
            speed_xml(&velocity),
            "<tptz:Velocity><tt:PanTilt x=\"0.5\" y=\"-0.5\"></tt:PanTilt><tt:Zoom x=\"0.1\"></tt:Zoom></tptz:Velocity>"
        );
    }

    #[test]
    fn decodes_status() {
        let resp = r#"<GetStatusResponse><PTZStatus>
            <Position><PanTilt x="10.5" y="-3" space="ptspace"></PanTilt><Zoom x="0.5" space="zspace"></Zoom></Position>
            <MoveStatus><PanTilt>MOVING</PanTilt><Zoom>IDLE</Zoom></MoveStatus>
            <Error></Error><UtcTime>2026-10-12T09:00:00Z</UtcTime>
            </PTZStatus></GetStatusResponse>"#;
        let st = parse_ptz_status(resp).unwrap();
        assert_eq!(st.position.pan_tilt.as_ref().unwrap().x, 10.5);
        assert_eq!(st.position.pan_tilt.as_ref().unwrap().space, "ptspace");
        assert_eq!(st.position.zoom.as_ref().unwrap().x, 0.5);
        assert_eq!(st.move_status.as_ref().unwrap().pan_tilt, "MOVING");
        assert_eq!(st.utc_time, "2026-10-12T09:00:00Z");
    }

    #[test]
    fn decodes_presets() {
        let resp = r#"<GetPresetsResponse>
            <Preset token="p1"><Name>Door</Name></Preset>
            <Preset token="p2"><Name>Gate</Name></Preset>
            </GetPresetsResponse>"#;
        let presets = parse_ptz_presets(resp).unwrap();
        assert_eq!(presets.len(), 2);
        assert_eq!(
            (presets[0].token.as_str(), presets[0].name.as_str()),
            ("p1", "Door")
        );
    }

    #[test]
    fn decodes_configurations() {
        let resp = r#"<GetConfigurationsResponse>
            <PTZConfiguration token="ptz-1"><Name>Main</Name><UseCount>3</UseCount><NodeToken>node-1</NodeToken>
            <DefaultAbsolutePantiltPositionSpace>abs-space</DefaultAbsolutePantiltPositionSpace>
            <DefaultPTZTimeout>PT10S</DefaultPTZTimeout>
            <DefaultPTZSpeed><tt:PanTilt x="1" y="1" space="s"></tt:PanTilt></DefaultPTZSpeed>
            <PanTiltLimits><Range><URI>space</URI><XRange><Min>-1</Min><Max>1</Max></XRange><YRange><Min>-0.5</Min><Max>0.5</Max></YRange></Range></PanTiltLimits>
            </PTZConfiguration></GetConfigurationsResponse>"#;
        let configs = parse_ptz_configurations_body(resp, "GetConfigurationsResponse").unwrap();
        assert_eq!(configs.len(), 1);
        assert_eq!(
            (configs[0].token.as_str(), configs[0].name.as_str()),
            ("ptz-1", "Main")
        );
        assert_eq!(configs[0].node_token, "node-1");
        assert_eq!(configs[0].pan_tilt_limits_x_range, Some((-1.0, 1.0)));
        assert_eq!(configs[0].pan_tilt_limits_y_range, Some((-0.5, 0.5)));
        assert_eq!(
            configs[0].default_ptz_speed.pan_tilt.as_ref().unwrap().x,
            1.0
        );
    }

    #[test]
    fn decodes_nodes() {
        let resp = r#"<GetNodesResponse><PTZNode token="node-1">
            <Name>PT</Name><HomeSupported>true</HomeSupported><MaximumNumberOfPresets>16</MaximumNumberOfPresets>
            <PanTiltSpaces><AbsolutePanTiltPositionSpace><URI>abs</URI></AbsolutePanTiltPositionSpace></PanTiltSpaces>
            <PanTiltLimits><Range><XRange><Min>-1</Min><Max>1</Max></XRange><YRange><Min>-0.5</Min><Max>0.5</Max></YRange></Range></PanTiltLimits>
            <ZoomLimits><Range><XRange><Min>0</Min><Max>1</Max></XRange></Range></ZoomLimits>
            </PTZNode></GetNodesResponse>"#;
        let nodes = parse_ptz_nodes(resp).unwrap();
        assert_eq!(nodes.len(), 1);
        assert!(nodes[0].home_supported);
        assert_eq!(nodes[0].maximum_number_of_presets, 16);
        assert_eq!(nodes[0].supported_pantilt_spaces, vec!["abs"]);
        assert_eq!(nodes[0].pan_tilt_limits, Some((-1.0, -0.5, 1.0, 0.5)));
        assert_eq!(nodes[0].zoom_limits, Some((0.0, 1.0)));
    }

    // -----------------------------------------------------------------------
    // PresetTour (twin of onvif-go #190)
    // -----------------------------------------------------------------------

    #[test]
    fn preset_tour_duration_round_trips() {
        assert_eq!(format_ptz_duration(Duration::ZERO), "PT0S");
        assert_eq!(format_ptz_duration(Duration::from_secs(3)), "PT3S");
        assert_eq!(format_ptz_duration(Duration::from_secs(45)), "PT45S");
        assert_eq!(format_ptz_duration(Duration::from_secs(60)), "PT1M");
        assert_eq!(format_ptz_duration(Duration::from_secs(90)), "PT1M30S");
        assert_eq!(format_ptz_duration(Duration::from_secs(3600)), "PT1H");
        assert_eq!(format_ptz_duration(Duration::from_secs(3665)), "PT1H1M5S");

        assert_eq!(parse_ptz_duration("PT5S"), Duration::from_secs(5));
        assert_eq!(parse_ptz_duration("PT30S"), Duration::from_secs(30));
        assert_eq!(parse_ptz_duration("PT1M"), Duration::from_secs(60));
        assert_eq!(parse_ptz_duration("PT1M30S"), Duration::from_secs(90));
        assert_eq!(parse_ptz_duration("PT1H"), Duration::from_secs(3600));
        assert_eq!(parse_ptz_duration("PT1H1M5S"), Duration::from_secs(3665));
        assert_eq!(parse_ptz_duration("P1D"), Duration::from_secs(86_400));
        assert_eq!(parse_ptz_duration("PT0.5S"), Duration::from_millis(500));
        assert_eq!(parse_ptz_duration(""), Duration::ZERO);
        assert_eq!(parse_ptz_duration("garbage"), Duration::ZERO);
        assert_eq!(parse_ptz_duration("-PT5S"), Duration::ZERO);
    }

    #[test]
    fn decodes_preset_tours() {
        let resp = r#"<GetPresetToursResponse>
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
                <TourSpot>
                    <PresetDetail>
                        <PTZPosition><PanTilt x="10" y="20"/><Zoom x="1.5"/></PTZPosition>
                    </PresetDetail>
                </TourSpot>
                <TourSpot>
                    <PresetDetail><Home>true</Home></PresetDetail>
                </TourSpot>
            </PresetTour>
        </GetPresetToursResponse>"#;
        let tours = parse_preset_tours(resp).unwrap();
        assert_eq!(tours.len(), 1);
        let tour = &tours[0];
        assert_eq!(tour.token, "tour-1");
        assert_eq!(tour.name, "Perimeter");
        assert!(tour.auto_start);
        assert_eq!(tour.status.state, PRESET_TOUR_STATE_TOURING);
        assert_eq!(
            tour.status
                .current_tour_spot
                .as_ref()
                .unwrap()
                .preset_detail
                .preset_token,
            "preset-2"
        );
        let cond = &tour.starting_condition;
        assert_eq!(cond.recurring_time, Some(3));
        assert_eq!(cond.recurring_duration, Duration::from_secs(30));
        assert_eq!(cond.direction, PRESET_TOUR_DIRECTION_BACKWARD);
        assert!(cond.random_preset_order);
        assert_eq!(tour.tour_spots.len(), 3);

        let spot0 = &tour.tour_spots[0];
        assert_eq!(spot0.preset_detail.preset_token, "preset-1");
        let speed = spot0.speed.as_ref().unwrap();
        let pt = speed.pan_tilt.as_ref().unwrap();
        assert_eq!((pt.x, pt.y), (0.5, -0.25));
        assert_eq!(speed.zoom.as_ref().unwrap().x, 0.125);
        assert_eq!(spot0.stay_time, Duration::from_secs(5));

        let pos = tour.tour_spots[1]
            .preset_detail
            .ptz_position
            .as_ref()
            .unwrap();
        assert_eq!(
            (
                pos.pan_tilt.as_ref().unwrap().x,
                pos.pan_tilt.as_ref().unwrap().y
            ),
            (10.0, 20.0)
        );
        assert_eq!(pos.zoom.as_ref().unwrap().x, 1.5);
        assert_eq!(tour.tour_spots[2].preset_detail.home, Some(true));
    }

    #[test]
    fn decodes_preset_tour() {
        let resp = r#"<GetPresetTourResponse>
            <PresetTour token="tour-1"><Name>Night</Name><Status><State>Idle</State></Status><AutoStart>false</AutoStart><StartingCondition/></PresetTour>
        </GetPresetTourResponse>"#;
        let tour = parse_preset_tour(resp).unwrap();
        assert_eq!(tour.token, "tour-1");
        assert_eq!(tour.name, "Night");
        assert_eq!(tour.status.state, PRESET_TOUR_STATE_IDLE);
    }

    #[test]
    fn decodes_preset_tour_options() {
        let resp = r#"<GetPresetTourOptionsResponse>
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
                        <ZoomPositionSpace>
                            <URI>http://www.onvif.org/ver10/tptz/ZoomSpaces/PositionGenericSpace</URI>
                            <XRange><Min>0</Min><Max>1</Max></XRange>
                        </ZoomPositionSpace>
                    </PresetDetail>
                    <StayTime><Min>PT1S</Min><Max>PT10S</Max></StayTime>
                </TourSpot>
            </Options>
        </GetPresetTourOptionsResponse>"#;
        let opts = parse_preset_tour_options(resp).unwrap();
        assert!(opts.auto_start);
        assert_eq!(
            opts.starting_condition.recurring_time,
            Some(IntRange { min: 1, max: 5 })
        );
        assert_eq!(
            opts.starting_condition.recurring_duration,
            Some(DurationRange {
                min: Duration::from_secs(10),
                max: Duration::from_secs(60),
            })
        );
        assert_eq!(
            opts.starting_condition.directions,
            vec![
                PRESET_TOUR_DIRECTION_FORWARD,
                PRESET_TOUR_DIRECTION_BACKWARD
            ]
        );
        let detail = &opts.tour_spot.preset_detail;
        assert_eq!(detail.preset_tokens, vec!["preset-1", "preset-2"]);
        assert_eq!(detail.home, Some(true));
        let pan_tilt_space = detail.pan_tilt_position_space.as_ref().unwrap();
        assert_eq!(
            pan_tilt_space.uri,
            "http://www.onvif.org/ver10/tptz/PanTiltSpaces/PositionGenericSpace"
        );
        assert_eq!(
            pan_tilt_space.x_range,
            Some(FloatRange {
                min: -1.0,
                max: 1.0
            })
        );
        assert_eq!(
            pan_tilt_space.y_range,
            Some(FloatRange {
                min: -2.0,
                max: 2.0
            })
        );
        let zoom_space = detail.zoom_position_space.as_ref().unwrap();
        assert_eq!(zoom_space.x_range, Some(FloatRange { min: 0.0, max: 1.0 }));
        assert_eq!(
            opts.tour_spot.stay_time,
            Some(DurationRange {
                min: Duration::from_secs(1),
                max: Duration::from_secs(10),
            })
        );
    }

    #[test]
    fn decodes_supported_preset_tour_on_nodes() {
        let resp = r#"<GetNodesResponse><PTZNode token="n1"><Name>Node</Name><SupportedPTZSpaces/><MaximumNumberOfPresets>8</MaximumNumberOfPresets><HomeSupported>true</HomeSupported><Extension><SupportedPresetTour><MaximumNumberOfPresetTours>2</MaximumNumberOfPresetTours><PTZPresetTourOperation>Start</PTZPresetTourOperation><PTZPresetTourOperation>Stop</PTZPresetTourOperation></SupportedPresetTour></Extension></PTZNode></GetNodesResponse>"#;
        let nodes = parse_ptz_nodes(resp).unwrap();
        assert_eq!(nodes.len(), 1);
        let sup = nodes[0].supported_preset_tour.as_ref().unwrap();
        assert_eq!(sup.maximum_number_of_preset_tours, 2);
        assert_eq!(
            sup.operations,
            vec![PRESET_TOUR_OPERATION_START, PRESET_TOUR_OPERATION_STOP]
        );
        assert_eq!(PRESET_TOUR_OPERATION_RESUME, PRESET_TOUR_OPERATION_START);
    }

    #[test]
    fn preset_tour_modify_golden_and_validation() {
        let tour = PresetTour {
            token: "tour-1".into(),
            name: "Night".into(),
            auto_start: true,
            starting_condition: PresetTourStartingCondition {
                recurring_time: Some(2),
                recurring_duration: Duration::from_secs(45),
                direction: PRESET_TOUR_DIRECTION_FORWARD.into(),
                random_preset_order: true,
            },
            tour_spots: vec![
                PresetTourSpot {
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
                },
                PresetTourSpot {
                    preset_detail: PresetTourPresetDetail {
                        ptz_position: Some(PtzVector {
                            pan_tilt: Some(Vector2D {
                                x: 1.0,
                                y: 2.0,
                                space: String::new(),
                            }),
                            zoom: None,
                        }),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                PresetTourSpot {
                    preset_detail: PresetTourPresetDetail {
                        home: Some(true),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        assert_eq!(
            preset_tour_xml(&tour).unwrap(),
            concat!(
                "<tptz:PresetTour token=\"tour-1\">",
                "<tt:Name>Night</tt:Name>",
                "<tt:Status><tt:State>Idle</tt:State></tt:Status>",
                "<tt:AutoStart>true</tt:AutoStart>",
                "<tt:StartingCondition RandomPresetOrder=\"true\">",
                "<tt:RecurringTime>2</tt:RecurringTime>",
                "<tt:RecurringDuration>PT45S</tt:RecurringDuration>",
                "<tt:Direction>Forward</tt:Direction>",
                "</tt:StartingCondition>",
                "<tt:TourSpot><tt:PresetDetail><tt:PresetToken>preset-1</tt:PresetToken></tt:PresetDetail>",
                "<tt:Speed><tt:PanTilt x=\"0.5\" y=\"0.25\"></tt:PanTilt><tt:Zoom x=\"0.5\"></tt:Zoom></tt:Speed>",
                "<tt:StayTime>PT3S</tt:StayTime></tt:TourSpot>",
                "<tt:TourSpot><tt:PresetDetail><tt:PTZPosition><tt:PanTilt x=\"1\" y=\"2\"></tt:PanTilt></tt:PTZPosition></tt:PresetDetail></tt:TourSpot>",
                "<tt:TourSpot><tt:PresetDetail><tt:Home>true</tt:Home></tt:PresetDetail></tt:TourSpot>",
                "</tptz:PresetTour>"
            )
        );

        let empty_token = preset_tour_xml(&PresetTour::default()).unwrap_err();
        assert!(matches!(empty_token, ClientError::InvalidArgument(_)));

        for detail in [
            PresetTourPresetDetail::default(),
            PresetTourPresetDetail {
                preset_token: "p".into(),
                home: Some(true),
                ..Default::default()
            },
        ] {
            let bad = PresetTour {
                token: "tour-1".into(),
                tour_spots: vec![PresetTourSpot {
                    preset_detail: detail,
                    ..Default::default()
                }],
                ..Default::default()
            };
            let err = preset_tour_xml(&bad).unwrap_err();
            assert!(matches!(err, ClientError::InvalidArgument(_)));
        }
    }

    #[tokio::test]
    async fn preset_tour_invalid_operation_never_reaches_wire() {
        let client = SoapClient::new("http://127.0.0.1:1/onvif/ptz").unwrap();
        let err = client
            .ptz_operate_preset_tour("profile-1", "tour-1", "")
            .await
            .unwrap_err();
        assert!(matches!(err, ClientError::InvalidArgument(_)));
    }

    #[test]
    fn ptz_set_configuration_golden() {
        let config = PtzConfiguration {
            token: "ptz-1".into(),
            name: "Main".into(),
            use_count: 2,
            node_token: "node-1".into(),
            default_ptz_speed: PtzSpeed {
                pan_tilt: Some(Vector2D {
                    x: 0.5,
                    y: 0.25,
                    space: String::new(),
                }),
                zoom: None,
            },
            default_ptz_timeout: "PT10S".into(),
            pan_tilt_limits: Some(PanTiltLimits {
                range: Some(Space2DDescription {
                    uri: "http://example/pt".into(),
                    x_range: Some(FloatRange {
                        min: -180.0,
                        max: 180.0,
                    }),
                    y_range: Some(FloatRange {
                        min: -90.0,
                        max: 90.0,
                    }),
                }),
            }),
            zoom_limits: Some(ZoomLimits {
                range: Some(Space1DDescription {
                    uri: "http://example/z".into(),
                    x_range: Some(FloatRange { min: 0.0, max: 1.0 }),
                }),
            }),
            ..Default::default()
        };
        assert_eq!(
            ptz_set_configuration_request(&config, true),
            "<tptz:SetConfiguration xmlns:tptz=\"http://www.onvif.org/ver20/ptz/wsdl\" \
             xmlns:tt=\"http://www.onvif.org/ver10/schema\">\
             <tptz:PTZConfiguration token=\"ptz-1\"><tt:Name>Main</tt:Name><tt:UseCount>2</tt:UseCount>\
             <tt:NodeToken>node-1</tt:NodeToken><tt:DefaultPTZSpeed><tt:PanTilt x=\"0.5\" y=\"0.25\"></tt:PanTilt>\
             </tt:DefaultPTZSpeed><tt:DefaultPTZTimeout>PT10S</tt:DefaultPTZTimeout>\
             <tt:PanTiltLimits><tt:Range><tt:URI>http://example/pt</tt:URI>\
             <tt:XRange><Min>-180</Min><Max>180</Max></tt:XRange>\
             <tt:YRange><Min>-90</Min><Max>90</Max></tt:YRange></tt:Range></tt:PanTiltLimits>\
             <tt:ZoomLimits><tt:Range><tt:URI>http://example/z</tt:URI>\
             <tt:XRange><Min>0</Min><Max>1</Max></tt:XRange></tt:Range></tt:ZoomLimits>\
             </tptz:PTZConfiguration><tptz:ForcePersistence>true</tptz:ForcePersistence>\
             </tptz:SetConfiguration>"
        );

        // Flat ranges fall back when the structured limits are unset.
        let flat = PtzConfiguration {
            token: "ptz-2".into(),
            pan_tilt_limits_x_range: Some((-1.0, 1.0)),
            pan_tilt_limits_y_range: Some((-2.0, 2.0)),
            zoom_limits_x_range: Some((0.0, 4.0)),
            ..Default::default()
        };
        let xml = ptz_set_configuration_request(&flat, false);
        assert!(xml.contains("<tt:PanTiltLimits><tt:Range><tt:URI></tt:URI>"));
        assert!(xml.contains("<tt:YRange><Min>-2</Min><Max>2</Max></tt:YRange>"));
        assert!(xml.contains("<tt:ZoomLimits><tt:Range><tt:URI></tt:URI>"));
        assert!(xml.contains("<tptz:ForcePersistence>false</tptz:ForcePersistence>"));
    }

    #[test]
    fn decodes_ptz_configuration_options() {
        let resp = r#"<GetConfigurationOptionsResponse><PTZConfigurationOptions>
            <Spaces>
                <AbsolutePanTiltPositionSpace><URI>abs-pt</URI><XRange><Min>-1</Min><Max>1</Max></XRange><YRange><Min>-2</Min><Max>2</Max></YRange></AbsolutePanTiltPositionSpace>
                <AbsoluteZoomPositionSpace><URI>abs-z</URI><XRange><Min>0</Min><Max>1</Max></XRange></AbsoluteZoomPositionSpace>
                <RelativePanTiltTranslationSpace><URI>rel-pt</URI><XRange><Min>-0.5</Min><Max>0.5</Max></XRange></RelativePanTiltTranslationSpace>
                <RelativeZoomTranslationSpace><URI>rel-z</URI><XRange><Min>-1</Min><Max>1</Max></XRange></RelativeZoomTranslationSpace>
                <ContinuousPanTiltVelocitySpace><URI>cont-pt</URI><XRange><Min>-0.1</Min><Max>0.1</Max></XRange></ContinuousPanTiltVelocitySpace>
                <ContinuousZoomVelocitySpace><URI>cont-z</URI><XRange><Min>-0.1</Min><Max>0.1</Max></XRange></ContinuousZoomVelocitySpace>
            </Spaces>
            <PTZTimeout>PT10S</PTZTimeout>
        </PTZConfigurationOptions></GetConfigurationOptionsResponse>"#;
        let opts = parse_ptz_configuration_options(resp).unwrap();
        assert_eq!(opts.spaces.absolute_pan_tilt_position_space.len(), 1);
        let space = &opts.spaces.absolute_pan_tilt_position_space[0];
        assert_eq!(space.uri, "abs-pt");
        assert_eq!(
            space.x_range,
            Some(FloatRange {
                min: -1.0,
                max: 1.0
            })
        );
        assert_eq!(
            space.y_range,
            Some(FloatRange {
                min: -2.0,
                max: 2.0
            })
        );
        assert_eq!(opts.spaces.absolute_zoom_position_space[0].uri, "abs-z");
        assert_eq!(
            opts.spaces.relative_pan_tilt_translation_space[0].uri,
            "rel-pt"
        );
        assert_eq!(opts.spaces.relative_zoom_translation_space[0].uri, "rel-z");
        assert_eq!(
            opts.spaces.continuous_pan_tilt_velocity_space[0].uri,
            "cont-pt"
        );
        assert_eq!(opts.spaces.continuous_zoom_velocity_space[0].uri, "cont-z");
        assert_eq!(opts.ptz_timeout, Duration::from_secs(10));
    }

    #[test]
    fn decodes_rich_limits_on_configurations() {
        let resp = r#"<GetConfigurationsResponse>
            <PTZConfiguration token="ptz-1"><Name>Main</Name><UseCount>3</UseCount><NodeToken>node-1</NodeToken>
            <PanTiltLimits><Range><URI>http://example/pt</URI><XRange><Min>-180</Min><Max>180</Max></XRange><YRange><Min>-90</Min><Max>90</Max></YRange></Range></PanTiltLimits>
            <ZoomLimits><Range><URI>http://example/z</URI><XRange><Min>0</Min><Max>4</Max></XRange></Range></ZoomLimits>
            </PTZConfiguration></GetConfigurationsResponse>"#;
        let configs = parse_ptz_configurations_body(resp, "GetConfigurationsResponse").unwrap();
        assert_eq!(configs.len(), 1);
        let cfg = &configs[0];
        assert_eq!(cfg.pan_tilt_limits_x_range, Some((-180.0, 180.0)));
        assert_eq!(cfg.pan_tilt_limits_y_range, Some((-90.0, 90.0)));
        let pt = cfg
            .pan_tilt_limits
            .as_ref()
            .unwrap()
            .range
            .as_ref()
            .unwrap();
        assert_eq!(pt.uri, "http://example/pt");
        assert_eq!(
            pt.x_range,
            Some(FloatRange {
                min: -180.0,
                max: 180.0
            })
        );
        assert_eq!(
            pt.y_range,
            Some(FloatRange {
                min: -90.0,
                max: 90.0
            })
        );
        let z = cfg.zoom_limits.as_ref().unwrap().range.as_ref().unwrap();
        assert_eq!(z.uri, "http://example/z");
        assert_eq!(z.x_range, Some(FloatRange { min: 0.0, max: 4.0 }));
    }
}
