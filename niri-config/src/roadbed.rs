use crate::utils::{Flag, MergeWith};
use crate::FloatOrInt;

/// Top-level `roadbed { ... }` configuration section.
///
/// Every sub-block is optional and ships with Nord / Lamproom defaults so
/// existing `niri/config.kdl` files validate unchanged.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Roadbed {
    pub siding: RoadbedSiding,
    pub trust: RoadbedTrust,
    pub privacy: RoadbedPrivacy,
    pub oled: RoadbedOled,
    pub pbp: RoadbedPbp,
    pub tracks: RoadbedTracks,
    pub fx: RoadbedFx,
}

#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq)]
pub struct RoadbedPart {
    #[knuffel(child)]
    pub siding: Option<RoadbedSidingPart>,
    #[knuffel(child)]
    pub trust: Option<RoadbedTrustPart>,
    #[knuffel(child)]
    pub privacy: Option<RoadbedPrivacyPart>,
    #[knuffel(child)]
    pub oled: Option<RoadbedOledPart>,
    #[knuffel(child)]
    pub pbp: Option<RoadbedPbpPart>,
    #[knuffel(child)]
    pub tracks: Option<RoadbedTracksPart>,
    #[knuffel(child)]
    pub fx: Option<RoadbedFxPart>,
}

impl MergeWith<RoadbedPart> for Roadbed {
    fn merge_with(&mut self, part: &RoadbedPart) {
        merge!((self, part), siding, trust, privacy, oled, pbp, tracks, fx);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoadbedSiding {
    pub enabled: bool,
    pub workspace_name: String,
    pub default_hz: u32,
    pub focus_steal_immunity: bool,
    pub token_ttl_secs: u64,
}

impl Default for RoadbedSiding {
    fn default() -> Self {
        Self {
            enabled: true,
            workspace_name: String::from("10"),
            default_hz: 60,
            focus_steal_immunity: true,
            token_ttl_secs: 60,
        }
    }
}

#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq, Eq)]
pub struct RoadbedSidingPart {
    #[knuffel(child)]
    pub enabled: Option<Flag>,
    #[knuffel(child, unwrap(argument))]
    pub workspace_name: Option<String>,
    #[knuffel(child, unwrap(argument))]
    pub default_hz: Option<u32>,
    #[knuffel(child)]
    pub focus_steal_immunity: Option<Flag>,
    #[knuffel(child, unwrap(argument))]
    pub token_ttl_secs: Option<u64>,
}

impl MergeWith<RoadbedSidingPart> for RoadbedSiding {
    fn merge_with(&mut self, part: &RoadbedSidingPart) {
        merge!((self, part), enabled, focus_steal_immunity);
        merge_clone!((self, part), workspace_name, default_hz, token_ttl_secs);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoadbedTrust {
    pub enabled: bool,
    pub block_virtual_input: bool,
    pub exclude_from_capture: bool,
    pub allow_bins: Vec<String>,
    pub dim_color: String,
}

impl Default for RoadbedTrust {
    fn default() -> Self {
        Self {
            enabled: true,
            block_virtual_input: true,
            exclude_from_capture: true,
            allow_bins: vec![
                String::from("/usr/bin/broker-dialog"),
                String::from("/usr/bin/credential-broker"),
                String::from("/usr/bin/depot-polkit"),
                String::from("/usr/bin/lamproom-polkit"),
            ],
            dim_color: String::from("#2e3440cc"),
        }
    }
}

#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq, Eq)]
pub struct RoadbedTrustPart {
    #[knuffel(child)]
    pub enabled: Option<Flag>,
    #[knuffel(child)]
    pub block_virtual_input: Option<Flag>,
    #[knuffel(child)]
    pub exclude_from_capture: Option<Flag>,
    #[knuffel(child, unwrap(arguments))]
    pub allow_bins: Option<Vec<String>>,
    #[knuffel(child, unwrap(argument))]
    pub dim_color: Option<String>,
}

impl MergeWith<RoadbedTrustPart> for RoadbedTrust {
    fn merge_with(&mut self, part: &RoadbedTrustPart) {
        merge!(
            (self, part),
            enabled,
            block_virtual_input,
            exclude_from_capture
        );
        merge_clone!((self, part), allow_bins, dim_color);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoadbedPrivacy {
    pub enabled: bool,
    pub default_mode: String,
    pub redact_app_ids: Vec<String>,
}

impl Default for RoadbedPrivacy {
    fn default() -> Self {
        Self {
            enabled: true,
            default_mode: String::from("solid"),
            redact_app_ids: vec![
                String::from("io.github.nathanielinman.BrokerDialog"),
                String::from("org.lamproom.SignalBox"),
                String::from("org.lamproom.Polkit"),
                String::from("org.keepassxc.KeePassXC"),
                String::from("Bitwarden"),
            ],
        }
    }
}

#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq, Eq)]
pub struct RoadbedPrivacyPart {
    #[knuffel(child)]
    pub enabled: Option<Flag>,
    #[knuffel(child, unwrap(argument))]
    pub default_mode: Option<String>,
    #[knuffel(child, unwrap(arguments))]
    pub redact_app_ids: Option<Vec<String>>,
}

impl MergeWith<RoadbedPrivacyPart> for RoadbedPrivacy {
    fn merge_with(&mut self, part: &RoadbedPrivacyPart) {
        merge!((self, part), enabled);
        merge_clone!((self, part), default_mode, redact_app_ids);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoadbedOled {
    pub enabled: bool,
    pub micro_shift_px: i32,
    pub shift_interval_secs: u64,
    pub keep_dp_link_on_blank: bool,
}

impl Default for RoadbedOled {
    fn default() -> Self {
        Self {
            enabled: true,
            micro_shift_px: 2,
            shift_interval_secs: 180,
            keep_dp_link_on_blank: true,
        }
    }
}

#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq, Eq)]
pub struct RoadbedOledPart {
    #[knuffel(child)]
    pub enabled: Option<Flag>,
    #[knuffel(child, unwrap(argument))]
    pub micro_shift_px: Option<i32>,
    #[knuffel(child, unwrap(argument))]
    pub shift_interval_secs: Option<u64>,
    #[knuffel(child)]
    pub keep_dp_link_on_blank: Option<Flag>,
}

impl MergeWith<RoadbedOledPart> for RoadbedOled {
    fn merge_with(&mut self, part: &RoadbedOledPart) {
        merge!((self, part), enabled, keep_dp_link_on_blank);
        merge_clone!((self, part), micro_shift_px, shift_interval_secs);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoadbedPbp {
    pub enabled: bool,
    pub mode: String,
    pub outputs: Vec<String>,
    pub physical_mm_override: Option<String>,
}

impl Default for RoadbedPbp {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: String::from("dual"),
            outputs: Vec::new(),
            physical_mm_override: None,
        }
    }
}

#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq, Eq)]
pub struct RoadbedPbpPart {
    #[knuffel(child)]
    pub enabled: Option<Flag>,
    #[knuffel(child, unwrap(argument))]
    pub mode: Option<String>,
    #[knuffel(child, unwrap(arguments))]
    pub outputs: Option<Vec<String>>,
    #[knuffel(child, unwrap(argument))]
    pub physical_mm_override: Option<String>,
}

impl MergeWith<RoadbedPbpPart> for RoadbedPbp {
    fn merge_with(&mut self, part: &RoadbedPbpPart) {
        merge!((self, part), enabled);
        merge_clone!((self, part), mode, outputs);
        merge_clone_opt!((self, part), physical_mm_override);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoadbedTracks {
    pub enabled: bool,
    pub default_profile: String,
}

impl Default for RoadbedTracks {
    fn default() -> Self {
        Self {
            enabled: true,
            default_profile: String::from("desk"),
        }
    }
}

#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq, Eq)]
pub struct RoadbedTracksPart {
    #[knuffel(child)]
    pub enabled: Option<Flag>,
    #[knuffel(child, unwrap(argument))]
    pub default_profile: Option<String>,
}

impl MergeWith<RoadbedTracksPart> for RoadbedTracks {
    fn merge_with(&mut self, part: &RoadbedTracksPart) {
        merge!((self, part), enabled);
        merge_clone!((self, part), default_profile);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoadbedFx {
    pub enabled: bool,
    pub rounding_power: f64,
    pub ignore_alpha: f64,
    pub shadow_ignore_window: bool,
    pub border_angle_deg_per_sec: f64,
    pub no_anim_namespaces: Vec<String>,
}

impl Default for RoadbedFx {
    fn default() -> Self {
        Self {
            enabled: false,
            rounding_power: 2.0,
            ignore_alpha: 0.3,
            shadow_ignore_window: true,
            border_angle_deg_per_sec: 0.0,
            no_anim_namespaces: vec![String::from("lineside-picker")],
        }
    }
}

#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq)]
pub struct RoadbedFxPart {
    #[knuffel(child)]
    pub enabled: Option<Flag>,
    #[knuffel(child, unwrap(argument))]
    pub rounding_power: Option<FloatOrInt<0, 10>>,
    #[knuffel(child, unwrap(argument))]
    pub ignore_alpha: Option<FloatOrInt<0, 1>>,
    #[knuffel(child)]
    pub shadow_ignore_window: Option<Flag>,
    #[knuffel(child, unwrap(argument))]
    pub border_angle_deg_per_sec: Option<FloatOrInt<0, 720>>,
    #[knuffel(child, unwrap(arguments))]
    pub no_anim_namespaces: Option<Vec<String>>,
}

impl MergeWith<RoadbedFxPart> for RoadbedFx {
    fn merge_with(&mut self, part: &RoadbedFxPart) {
        merge!((self, part), enabled, shadow_ignore_window);
        if let Some(v) = part.rounding_power {
            self.rounding_power = v.0;
        }
        if let Some(v) = part.ignore_alpha {
            self.ignore_alpha = v.0;
        }
        if let Some(v) = part.border_angle_deg_per_sec {
            self.border_angle_deg_per_sec = v.0;
        }
        merge_clone!((self, part), no_anim_namespaces);
    }
}
