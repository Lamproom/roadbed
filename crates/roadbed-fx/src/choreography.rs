//! Per-window focus choreography (`fadeSwitch`, `fadeShadow`, `fadeDim`, `border`, `borderangle`).

use serde::{Deserialize, Serialize};

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

/// RGBA color in `[0.0, 1.0]` used for animated border transitions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RgbaColor {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl RgbaColor {
    pub const NORD_FROST: Self = Self {
        r: 0x81 as f64 / 255.0,
        g: 0xa1 as f64 / 255.0,
        b: 0xc1 as f64 / 255.0,
        a: 1.0,
    };
    pub const NORD_INACTIVE: Self = Self {
        r: 0x4c as f64 / 255.0,
        g: 0x56 as f64 / 255.0,
        b: 0x6a as f64 / 255.0,
        a: 1.0,
    };

    pub fn lerp(self, other: Self, t: f64) -> Self {
        Self {
            r: lerp(self.r, other.r, t),
            g: lerp(self.g, other.g, t),
            b: lerp(self.b, other.b, t),
            a: lerp(self.a, other.a, t),
        }
    }
}

/// Animated per-window appearance state updated every frame tick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FxWindowState {
    pub opacity: f64,
    pub target_opacity: f64,
    pub shadow_alpha: f64,
    pub target_shadow_alpha: f64,
    pub dim_amount: f64,
    pub target_dim_amount: f64,
    pub border_color: RgbaColor,
    pub target_border_color: RgbaColor,
    pub border_angle_deg: f64,
}

impl Default for FxWindowState {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            target_opacity: 1.0,
            shadow_alpha: 1.0,
            target_shadow_alpha: 1.0,
            dim_amount: 0.0,
            target_dim_amount: 0.0,
            border_color: RgbaColor::NORD_FROST,
            target_border_color: RgbaColor::NORD_FROST,
            border_angle_deg: 0.0,
        }
    }
}

impl FxWindowState {
    pub fn set_focused(&mut self, focused: bool) {
        if focused {
            self.target_opacity = 1.0;
            self.target_shadow_alpha = 1.0;
            self.target_dim_amount = 0.0;
            self.target_border_color = RgbaColor::NORD_FROST;
        } else {
            self.target_opacity = 0.92;
            self.target_shadow_alpha = 0.45;
            self.target_dim_amount = 0.14;
            self.target_border_color = RgbaColor::NORD_INACTIVE;
        }
    }

    pub fn step(&mut self, dt_secs: f64, border_angle_deg_per_sec: f64) {
        let rate = (dt_secs.max(0.0) * 8.0).clamp(0.0, 1.0);
        self.opacity = lerp(self.opacity, self.target_opacity, rate);
        self.shadow_alpha = lerp(self.shadow_alpha, self.target_shadow_alpha, rate);
        self.dim_amount = lerp(self.dim_amount, self.target_dim_amount, rate);
        self.border_color = self.border_color.lerp(self.target_border_color, rate);
        if border_angle_deg_per_sec > 0.0 {
            self.border_angle_deg =
                (self.border_angle_deg + border_angle_deg_per_sec * dt_secs.max(0.0)) % 360.0;
        }
    }
}
