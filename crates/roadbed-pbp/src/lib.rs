//! PBP virtual span topology, EDID physical-mm overrides, and atomic output transactions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Virtual Picture-by-Picture topology mode across paired physical outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TopologyMode {
    /// Two independent 16:9 halves (e.g. `DP-3` + `DP-2` at 2560x1440 each).
    #[default]
    Dual,
    /// Single seamless virtual 32:9 strip (5120x1440).
    Span32x9,
    /// Centered primary focus column flanked by left/right utility rails.
    FocusCenterRails,
}

impl TopologyMode {
    pub fn parse_strict(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dual" => Some(Self::Dual),
            "span" | "span-32x9" | "span_32x9" | "32x9" => Some(Self::Span32x9),
            "focus" | "focus-center-rails" | "focus_center_rails" | "rails" => {
                Some(Self::FocusCenterRails)
            }
            _ => None,
        }
    }

    pub fn parse(raw: &str) -> Self {
        Self::parse_strict(raw).unwrap_or(Self::Dual)
    }

    pub fn as_u32(self) -> u32 {
        match self {
            Self::Dual => 0,
            Self::Span32x9 => 1,
            Self::FocusCenterRails => 2,
        }
    }

    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::Span32x9,
            2 => Self::FocusCenterRails,
            _ => Self::Dual,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dual => "dual",
            Self::Span32x9 => "span_32x9",
            Self::FocusCenterRails => "focus_center_rails",
        }
    }
}

/// Output metadata override compensating for missing/wrong PBP EDID fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputOverride {
    pub make: String,
    pub model: String,
    pub physical_width_mm: u32,
    pub physical_height_mm: u32,
}

/// Logical geometry rectangle produced by a PBP topology layout solver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Result of computing virtual outputs for a PBP pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PbpLayout {
    pub mode: TopologyMode,
    pub regions: Vec<(String, VirtualRect)>,
}

/// Atomic multi-output configuration transaction with snapshot rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputTransaction {
    pub tx_id: u32,
    pub staged_mode: TopologyMode,
    pub previous_mode: TopologyMode,
}

/// Manages PBP topology modes, G9 EDID/mm overrides, and atomic output transactions.
#[derive(Debug, Clone)]
pub struct PbpEngine {
    pub enabled: bool,
    pub mode: TopologyMode,
    pub primary_output: String,
    pub secondary_output: String,
    pub physical_width_mm: u32,
    pub physical_height_mm: u32,
    overrides: BTreeMap<String, OutputOverride>,
    next_tx_id: u32,
    pending_tx: Option<OutputTransaction>,
}

impl Default for PbpEngine {
    fn default() -> Self {
        Self::new(
            false,
            TopologyMode::Dual,
            vec![String::from("DP-3"), String::from("DP-2")],
            Some("595x340"),
        )
    }
}

impl PbpEngine {
    pub fn new(
        enabled: bool,
        mode: TopologyMode,
        outputs: Vec<String>,
        physical_mm_override: Option<&str>,
    ) -> Self {
        let primary_output = outputs
            .first()
            .cloned()
            .unwrap_or_else(|| String::from("DP-3"));
        let secondary_output = outputs
            .get(1)
            .cloned()
            .unwrap_or_else(|| String::from("DP-2"));
        let (physical_width_mm, physical_height_mm) = physical_mm_override
            .and_then(parse_mm_pair)
            .unwrap_or((595, 340));

        let mut overrides = BTreeMap::new();
        overrides.insert(
            primary_output.clone(),
            OutputOverride {
                make: String::from("Samsung Electric Company"),
                model: String::from("LC49G95T PBP Left"),
                physical_width_mm,
                physical_height_mm,
            },
        );
        overrides.insert(
            secondary_output.clone(),
            OutputOverride {
                make: String::from("Samsung Electric Company"),
                model: String::from("LC49G95T PBP Right"),
                physical_width_mm,
                physical_height_mm,
            },
        );

        Self {
            enabled,
            mode,
            primary_output,
            secondary_output,
            physical_width_mm,
            physical_height_mm,
            overrides,
            next_tx_id: 1,
            pending_tx: None,
        }
    }

    pub fn override_for(&self, output_name: &str) -> Option<&OutputOverride> {
        self.overrides.get(output_name)
    }

    pub fn set_mode(&mut self, mode: TopologyMode) {
        self.mode = mode;
    }

    pub fn compute_layout(&self, half_width: i32, height: i32) -> PbpLayout {
        let w = half_width.max(1);
        let h = height.max(1);
        let regions = match self.mode {
            TopologyMode::Dual => vec![
                (
                    self.primary_output.clone(),
                    VirtualRect {
                        x: 0,
                        y: 0,
                        width: w,
                        height: h,
                    },
                ),
                (
                    self.secondary_output.clone(),
                    VirtualRect {
                        x: w,
                        y: 0,
                        width: w,
                        height: h,
                    },
                ),
            ],
            TopologyMode::Span32x9 => vec![(
                format!("{}+{}", self.primary_output, self.secondary_output),
                VirtualRect {
                    x: 0,
                    y: 0,
                    width: w * 2,
                    height: h,
                },
            )],
            TopologyMode::FocusCenterRails => {
                let total_w = w * 2;
                let center_w = (total_w as f64 * 0.5).round() as i32;
                let rail_w = (total_w - center_w) / 2;
                vec![
                    (
                        String::from("rail-left"),
                        VirtualRect {
                            x: 0,
                            y: 0,
                            width: rail_w,
                            height: h,
                        },
                    ),
                    (
                        String::from("focus-center"),
                        VirtualRect {
                            x: rail_w,
                            y: 0,
                            width: center_w,
                            height: h,
                        },
                    ),
                    (
                        String::from("rail-right"),
                        VirtualRect {
                            x: rail_w + center_w,
                            y: 0,
                            width: total_w - rail_w - center_w,
                            height: h,
                        },
                    ),
                ]
            }
        };
        PbpLayout {
            mode: self.mode,
            regions,
        }
    }

    /// Starts an atomic output transaction snapshotting the current topology mode.
    pub fn begin_tx(&mut self) -> u32 {
        let tx_id = self.next_tx_id;
        self.next_tx_id = self.next_tx_id.wrapping_add(1);
        self.pending_tx = Some(OutputTransaction {
            tx_id,
            staged_mode: self.mode,
            previous_mode: self.mode,
        });
        tx_id
    }

    pub fn stage_mode(&mut self, tx_id: u32, mode: TopologyMode) -> Result<(), String> {
        let Some(tx) = self.pending_tx.as_mut() else {
            return Err(String::from("no active output transaction"));
        };
        if tx.tx_id != tx_id {
            return Err(format!("transaction id mismatch: expected {}", tx.tx_id));
        }
        tx.staged_mode = mode;
        Ok(())
    }

    pub fn commit_tx(&mut self, tx_id: u32) -> Result<TopologyMode, String> {
        let Some(tx) = self.pending_tx.take() else {
            return Err(String::from("no active output transaction"));
        };
        if tx.tx_id != tx_id {
            self.pending_tx = Some(tx);
            return Err(format!("transaction id mismatch: got {tx_id}"));
        }
        self.mode = tx.staged_mode;
        Ok(self.mode)
    }

    pub fn rollback_tx(&mut self, tx_id: u32) -> Result<TopologyMode, String> {
        let Some(tx) = self.pending_tx.take() else {
            return Err(String::from("no active output transaction"));
        };
        if tx.tx_id != tx_id {
            self.pending_tx = Some(tx);
            return Err(format!("transaction id mismatch: got {tx_id}"));
        }
        self.mode = tx.previous_mode;
        Ok(self.mode)
    }
}

fn parse_mm_pair(raw: &str) -> Option<(u32, u32)> {
    let (w, h) = raw.trim().split_once('x').or_else(|| raw.split_once('X'))?;
    let w = w.trim().parse::<u32>().ok().filter(|&v| v > 0)?;
    let h = h.trim().parse::<u32>().ok().filter(|&v| v > 0)?;
    Some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbp_layouts_span_full_g9_geometry() {
        let mut engine = PbpEngine::default();
        assert_eq!(engine.override_for("DP-3").unwrap().physical_width_mm, 595);

        let dual = engine.compute_layout(2560, 1440);
        assert_eq!(dual.regions.len(), 2);
        assert_eq!(dual.regions[1].1.x, 2560);

        engine.set_mode(TopologyMode::Span32x9);
        let span = engine.compute_layout(2560, 1440);
        assert_eq!(span.regions.len(), 1);
        assert_eq!(span.regions[0].1.width, 5120);

        engine.set_mode(TopologyMode::FocusCenterRails);
        let focus = engine.compute_layout(2560, 1440);
        assert_eq!(focus.regions.len(), 3);
        let sum_w: i32 = focus.regions.iter().map(|(_, r)| r.width).sum();
        assert_eq!(sum_w, 5120);
        assert_eq!(focus.regions[1].1.width, 2560);
    }

    #[test]
    fn output_transaction_commits_and_rolls_back() {
        let mut engine = PbpEngine::default();
        let tx = engine.begin_tx();
        engine.stage_mode(tx, TopologyMode::Span32x9).unwrap();
        assert_eq!(engine.mode, TopologyMode::Dual);
        assert_eq!(engine.commit_tx(tx).unwrap(), TopologyMode::Span32x9);

        let tx2 = engine.begin_tx();
        engine
            .stage_mode(tx2, TopologyMode::FocusCenterRails)
            .unwrap();
        assert_eq!(engine.rollback_tx(tx2).unwrap(), TopologyMode::Span32x9);
    }
}
