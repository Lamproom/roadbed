//! Pure motion style evaluators for windows, workspaces, layers, special workspaces, and zoom.

use serde::{Deserialize, Serialize};

/// Computed 2D render transform for an animated surface or workspace.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FxTransform {
    pub offset_x: f64,
    pub offset_y: f64,
    pub scale_x: f64,
    pub scale_y: f64,
    pub alpha: f64,
}

impl Default for FxTransform {
    fn default() -> Self {
        Self {
            offset_x: 0.0,
            offset_y: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            alpha: 1.0,
        }
    }
}

/// Direction for slide transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SlideDir {
    Left,
    Right,
    Top,
    Bottom,
}

/// Window open/close transition style.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum WindowStyle {
    Popin { start_pct: f64 },
    Slide(SlideDir),
    Gnomed,
}

impl WindowStyle {
    pub fn evaluate(self, progress: f64, width: f64, height: f64) -> FxTransform {
        let p = progress.clamp(0.0, 1.0);
        let inv = 1.0 - p;
        match self {
            Self::Popin { start_pct } => {
                let s0 = (start_pct / 100.0).clamp(0.05, 1.0);
                let s = s0 + (1.0 - s0) * p;
                FxTransform {
                    offset_x: width * (1.0 - s) * 0.5,
                    offset_y: height * (1.0 - s) * 0.5,
                    scale_x: s,
                    scale_y: s,
                    alpha: p,
                }
            }
            Self::Slide(dir) => {
                let (dx, dy) = match dir {
                    SlideDir::Left => (-width * inv, 0.0),
                    SlideDir::Right => (width * inv, 0.0),
                    SlideDir::Top => (0.0, -height * inv),
                    SlideDir::Bottom => (0.0, height * inv),
                };
                FxTransform {
                    offset_x: dx,
                    offset_y: dy,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    alpha: p,
                }
            }
            Self::Gnomed => FxTransform {
                offset_x: 0.0,
                offset_y: height * (1.0 - (0.85 + 0.15 * p)) * 0.25,
                scale_x: 0.92 + 0.08 * p,
                scale_y: 0.85 + 0.15 * p,
                alpha: p,
            },
        }
    }
}

/// Workspace and special-workspace transition style.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum WorkspaceStyle {
    Slide,
    SlideVert,
    Fade,
    SlideFade { pct: f64 },
    SlideFadeVert { pct: f64 },
}

impl WorkspaceStyle {
    /// Evaluates incoming (`direction = 1.0` or `-1.0`) workspace transform.
    pub fn evaluate(self, progress: f64, width: f64, height: f64, direction: f64) -> FxTransform {
        let p = progress.clamp(0.0, 1.0);
        let inv = 1.0 - p;
        match self {
            Self::Slide => FxTransform {
                offset_x: width * direction * inv,
                offset_y: 0.0,
                scale_x: 1.0,
                scale_y: 1.0,
                alpha: 1.0,
            },
            Self::SlideVert => FxTransform {
                offset_x: 0.0,
                offset_y: height * direction * inv,
                scale_x: 1.0,
                scale_y: 1.0,
                alpha: 1.0,
            },
            Self::Fade => FxTransform {
                offset_x: 0.0,
                offset_y: 0.0,
                scale_x: 1.0,
                scale_y: 1.0,
                alpha: p,
            },
            Self::SlideFade { pct } => FxTransform {
                offset_x: width * (pct / 100.0).clamp(0.0, 1.0) * direction * inv,
                offset_y: 0.0,
                scale_x: 1.0,
                scale_y: 1.0,
                alpha: p,
            },
            Self::SlideFadeVert { pct } => FxTransform {
                offset_x: 0.0,
                offset_y: height * (pct / 100.0).clamp(0.0, 1.0) * direction * inv,
                scale_x: 1.0,
                scale_y: 1.0,
                alpha: p,
            },
        }
    }
}

/// Retained snapshot of a destroyed layer-shell surface so exit animations finish cleanly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerExitSnapshot {
    pub namespace: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub elapsed_ms: f64,
    pub duration_ms: f64,
}

impl LayerExitSnapshot {
    pub fn advance(&mut self, dt_ms: f64) -> bool {
        self.elapsed_ms = (self.elapsed_ms + dt_ms.max(0.0)).min(self.duration_ms.max(1.0));
        self.elapsed_ms < self.duration_ms
    }

    pub fn progress_out(&self) -> f64 {
        (1.0 - self.elapsed_ms / self.duration_ms.max(1.0)).clamp(0.0, 1.0)
    }
}

/// Evaluates cursor-centered magnification (`zoomFactor`).
pub fn evaluate_zoom_factor(
    zoom: f64,
    cursor_x: f64,
    cursor_y: f64,
    output_w: f64,
    output_h: f64,
) -> FxTransform {
    let z = zoom.clamp(1.0, 4.0);
    let cx = cursor_x.clamp(0.0, output_w.max(1.0));
    let cy = cursor_y.clamp(0.0, output_h.max(1.0));
    FxTransform {
        offset_x: cx * (1.0 - z),
        offset_y: cy * (1.0 - z),
        scale_x: z,
        scale_y: z,
        alpha: 1.0,
    }
}
