//! Capture-plane privacy redaction policy and exact window screen rects.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

/// How a sensitive window or surface is rendered on capture/screencast planes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RedactionMode {
    #[default]
    None,
    /// Replace pixels with solid Nord `#2e3440` panel fill.
    SolidNord,
    /// Replace pixels with heavy blur mask hint.
    HeavyBlur,
    /// Omit the surface completely from capture output.
    Omit,
}

impl RedactionMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" | "off" => Self::None,
            "blur" | "heavy_blur" | "heavy-blur" => Self::HeavyBlur,
            "omit" | "hide" | "hidden" => Self::Omit,
            _ => Self::SolidNord,
        }
    }

    pub fn as_u32(self) -> u32 {
        match self {
            Self::None => 0,
            Self::SolidNord => 1,
            Self::HeavyBlur => 2,
            Self::Omit => 3,
        }
    }

    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::SolidNord,
            2 => Self::HeavyBlur,
            3 => Self::Omit,
            _ => Self::None,
        }
    }
}

/// Destination render pipeline being assembled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTarget {
    /// Physical monitor output seen directly by the user.
    Output,
    /// Live PipeWire / portal screencast stream.
    Screencast,
    /// Static screenshot / `ext-image-copy-capture-v1` / Lineside grab.
    ScreenCapture,
}

/// Exact screen-space geometry for one mapped tiled or floating window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowScreenRect {
    pub window_id: u64,
    pub app_id: String,
    pub title: String,
    pub output: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub floating: bool,
    pub redaction: RedactionMode,
}

/// Manages per-surface and rule-based redaction for screencast and screenshot targets.
#[derive(Debug, Clone)]
pub struct PrivacyEngine {
    pub enabled: bool,
    pub default_mode: RedactionMode,
    redact_app_ids: HashSet<String>,
    surface_overrides: BTreeMap<u64, RedactionMode>,
    active_screencasts: u32,
}

impl Default for PrivacyEngine {
    fn default() -> Self {
        Self::new(
            true,
            RedactionMode::SolidNord,
            vec![
                String::from("io.github.nathanielinman.BrokerDialog"),
                String::from("org.lamproom.SignalBox"),
                String::from("org.lamproom.Polkit"),
                String::from("org.keepassxc.KeePassXC"),
                String::from("Bitwarden"),
            ],
        )
    }
}

impl PrivacyEngine {
    pub fn new(enabled: bool, default_mode: RedactionMode, redact_app_ids: Vec<String>) -> Self {
        Self {
            enabled,
            default_mode,
            redact_app_ids: redact_app_ids.into_iter().collect(),
            surface_overrides: BTreeMap::new(),
            active_screencasts: 0,
        }
    }

    pub fn set_app_ids(&mut self, app_ids: Vec<String>) {
        self.redact_app_ids = app_ids.into_iter().collect();
    }

    pub fn redact_app_ids(&self) -> Vec<String> {
        let mut out: Vec<String> = self.redact_app_ids.iter().cloned().collect();
        out.sort();
        out
    }

    pub fn set_window_override(&mut self, window_id: u64, mode: RedactionMode) {
        if mode == RedactionMode::None {
            self.surface_overrides.remove(&window_id);
        } else {
            self.surface_overrides.insert(window_id, mode);
        }
    }

    pub fn clear_window_override(&mut self, window_id: u64) {
        self.surface_overrides.remove(&window_id);
    }

    pub fn set_active_screencasts(&mut self, count: u32) {
        self.active_screencasts = count;
    }

    pub fn active_screencasts(&self) -> u32 {
        self.active_screencasts
    }

    /// Configured redaction mode for a window regardless of render target.
    pub fn policy_for_window(&self, window_id: u64, app_id: &str) -> RedactionMode {
        if !self.enabled {
            return RedactionMode::None;
        }
        if let Some(&mode) = self.surface_overrides.get(&window_id) {
            return mode;
        }
        if self.redact_app_ids.contains(app_id) {
            return self.default_mode;
        }
        RedactionMode::None
    }

    /// Effective redaction applied for a specific render target.
    ///
    /// Local physical outputs (`CaptureTarget::Output`) always display the real
    /// window unredacted; screencasts and screenshots apply redaction masks.
    pub fn effective_redaction(
        &self,
        window_id: u64,
        app_id: &str,
        is_trust_surface: bool,
        target: CaptureTarget,
    ) -> RedactionMode {
        match target {
            CaptureTarget::Output => RedactionMode::None,
            CaptureTarget::Screencast | CaptureTarget::ScreenCapture => {
                if is_trust_surface {
                    RedactionMode::Omit
                } else {
                    self.policy_for_window(window_id, app_id)
                }
            }
        }
    }
}
