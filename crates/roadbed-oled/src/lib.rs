//! OLED dwell telemetry, integer micro-shift, solid-black blanking, and idle inhibitors.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

/// Per-output OLED care state exposed over `zlr_panel_care_v1` and IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputCareStatus {
    pub output_name: String,
    pub shift_x: i32,
    pub shift_y: i32,
    pub blanked: bool,
    pub static_dwell_secs: u64,
    pub peak_zone_label: String,
}

/// Active Wayland idle inhibitor attributed to a client surface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdleInhibitorInfo {
    pub app_id: String,
    pub title: String,
    pub pid: i32,
    pub output_name: Option<String>,
}

const ORBIT: &[(i32, i32)] = &[
    (0, 0),
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
    (0, -1),
    (1, -1),
];

/// Manages OLED panel care across outputs while preserving DisplayPort links.
#[derive(Debug, Clone)]
pub struct OledCareEngine {
    pub enabled: bool,
    pub max_shift_px: i32,
    pub shift_interval_secs: u64,
    pub keep_dp_link_on_blank: bool,
    orbit_step: usize,
    dwell_by_output: BTreeMap<String, u64>,
    blanked_outputs: HashSet<String>,
    all_blanked: bool,
    inhibitors: Vec<IdleInhibitorInfo>,
}

impl Default for OledCareEngine {
    fn default() -> Self {
        Self::new(true, 2, 180, true)
    }
}

impl OledCareEngine {
    pub fn new(
        enabled: bool,
        max_shift_px: i32,
        shift_interval_secs: u64,
        keep_dp_link_on_blank: bool,
    ) -> Self {
        Self {
            enabled,
            max_shift_px: max_shift_px.clamp(0, 4),
            shift_interval_secs: shift_interval_secs.max(10),
            keep_dp_link_on_blank,
            orbit_step: 0,
            dwell_by_output: BTreeMap::new(),
            blanked_outputs: HashSet::new(),
            all_blanked: false,
            inhibitors: Vec::new(),
        }
    }

    pub fn set_micro_shift(&mut self, max_px: i32, interval_secs: u64) {
        self.max_shift_px = max_px.clamp(0, 4);
        self.shift_interval_secs = interval_secs.max(10);
    }

    /// Returns the current integer micro-shift offset bounded to `[-max_shift_px..=+max_shift_px]`.
    pub fn current_shift(&self) -> (i32, i32) {
        if !self.enabled || self.max_shift_px == 0 {
            return (0, 0);
        }
        let (dx, dy) = ORBIT[self.orbit_step % ORBIT.len()];
        (
            (dx * self.max_shift_px).clamp(-self.max_shift_px, self.max_shift_px),
            (dy * self.max_shift_px).clamp(-self.max_shift_px, self.max_shift_px),
        )
    }

    /// Advances static-zone dwell time for `output_name` and steps the integer orbit
    /// whenever elapsed dwell crosses `shift_interval_secs`.
    pub fn record_dwell(&mut self, output_name: &str, elapsed_secs: u64) {
        let entry = self
            .dwell_by_output
            .entry(output_name.to_owned())
            .or_insert(0);
        let prev_bucket = *entry / self.shift_interval_secs;
        *entry = entry.saturating_add(elapsed_secs);
        let next_bucket = *entry / self.shift_interval_secs;
        if self.enabled && next_bucket > prev_bucket {
            self.orbit_step = (self.orbit_step + 1) % ORBIT.len();
        }
    }

    /// Marks a specific output (or all outputs when `output_name` is `None`) as
    /// KMS solid-black blanked without dropping DisplayPort links.
    pub fn set_blank(&mut self, output_name: Option<&str>, blanked: bool) {
        match output_name {
            None => {
                self.all_blanked = blanked;
                if !blanked {
                    self.blanked_outputs.clear();
                }
            }
            Some(name) => {
                if blanked {
                    self.blanked_outputs.insert(name.to_owned());
                } else {
                    self.blanked_outputs.remove(name);
                    self.all_blanked = false;
                }
            }
        }
    }

    pub fn is_blanked(&self, output_name: &str) -> bool {
        self.all_blanked || self.blanked_outputs.contains(output_name)
    }

    pub fn replace_inhibitors(&mut self, inhibitors: Vec<IdleInhibitorInfo>) {
        self.inhibitors = inhibitors;
    }

    pub fn inhibitors(&self) -> &[IdleInhibitorInfo] {
        &self.inhibitors
    }

    pub fn statuses(&self, known_outputs: &[String]) -> Vec<OutputCareStatus> {
        let (shift_x, shift_y) = self.current_shift();
        let mut names: HashSet<String> = known_outputs.iter().cloned().collect();
        names.extend(self.dwell_by_output.keys().cloned());
        names.extend(self.blanked_outputs.iter().cloned());
        let mut sorted: Vec<String> = names.into_iter().collect();
        sorted.sort();
        sorted
            .into_iter()
            .map(|output_name| {
                let static_dwell_secs =
                    self.dwell_by_output.get(&output_name).copied().unwrap_or(0);
                let peak_zone_label = if static_dwell_secs >= 3600 {
                    String::from("top-bar-high")
                } else if static_dwell_secs >= 900 {
                    String::from("top-bar-warm")
                } else {
                    String::from("nominal")
                };
                OutputCareStatus {
                    blanked: self.is_blanked(&output_name),
                    output_name,
                    shift_x,
                    shift_y,
                    static_dwell_secs,
                    peak_zone_label,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn micro_shift_stays_integer_and_bounded() {
        let mut engine = OledCareEngine::new(true, 2, 60, true);
        for _ in 0..20 {
            let (dx, dy) = engine.current_shift();
            assert!((-2..=2).contains(&dx));
            assert!((-2..=2).contains(&dy));
            engine.record_dwell("DP-3", 60);
        }
        assert_eq!(engine.statuses(&["DP-3".into()])[0].static_dwell_secs, 1200);
        assert_eq!(
            engine.statuses(&["DP-3".into()])[0].peak_zone_label,
            "top-bar-warm"
        );
    }

    #[test]
    fn blanking_supports_single_and_all_outputs() {
        let mut engine = OledCareEngine::default();
        assert!(!engine.is_blanked("DP-3"));
        engine.set_blank(Some("DP-3"), true);
        assert!(engine.is_blanked("DP-3"));
        assert!(!engine.is_blanked("DP-2"));
        engine.set_blank(None, true);
        assert!(engine.is_blanked("DP-2"));
        engine.set_blank(None, false);
        assert!(!engine.is_blanked("DP-3"));
        assert!(!engine.is_blanked("DP-2"));
    }
}
