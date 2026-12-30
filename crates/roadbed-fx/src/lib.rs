//! Hyprland-parity hierarchical animation tree, focus choreography, and GLSL shaders.

pub mod choreography;
pub mod styles;
pub mod tree;

use std::collections::BTreeMap;

pub use choreography::{FxWindowState, RgbaColor};
pub use styles::{
    evaluate_zoom_factor, FxTransform, LayerExitSnapshot, SlideDir, WindowStyle, WorkspaceStyle,
};
pub use tree::{AnimNode, AnimSpec, AnimationTree, Curve};

/// Embedded GLSL ES fragment shader for Lp-norm superellipse clipping.
pub const SHADER_SQUIRCLE_CLIP: &str = include_str!("shaders/squircle_clip.frag");
/// Embedded GLSL ES fragment shader for rotating gradient borders.
pub const SHADER_BORDER_ANGLE: &str = include_str!("shaders/border_angle.frag");
/// Embedded GLSL ES fragment shader for shadows with `ignore_window` interior cutout.
pub const SHADER_SHADOW_IGNORE_WINDOW: &str = include_str!("shaders/shadow_ignore_window.frag");
/// Embedded GLSL ES fragment shader for blur compositing with `ignore_alpha` cutoff.
pub const SHADER_BLUR_IGNORE_ALPHA: &str = include_str!("shaders/blur_ignore_alpha.frag");

/// Runtime state for Roadbed's Hyprland-parity motion and shader engine.
#[derive(Debug, Clone)]
pub struct FxEngine {
    pub enabled: bool,
    pub tree: AnimationTree,
    pub rounding_power: f64,
    pub ignore_alpha: f64,
    pub shadow_ignore_window: bool,
    pub border_angle_deg_per_sec: f64,
    window_states: BTreeMap<u64, FxWindowState>,
    exit_snapshots: Vec<LayerExitSnapshot>,
}

impl Default for FxEngine {
    fn default() -> Self {
        Self::new(
            true,
            2.0,
            0.3,
            true,
            0.0,
            vec![String::from("lineside-picker")],
        )
    }
}

impl FxEngine {
    pub fn new(
        enabled: bool,
        rounding_power: f64,
        ignore_alpha: f64,
        shadow_ignore_window: bool,
        border_angle_deg_per_sec: f64,
        no_anim_namespaces: Vec<String>,
    ) -> Self {
        let mut tree = AnimationTree::default();
        tree.enabled = enabled;
        tree.set_no_anim_namespaces(no_anim_namespaces);
        Self {
            enabled,
            tree,
            rounding_power: rounding_power.clamp(1.0, 10.0),
            ignore_alpha: ignore_alpha.clamp(0.0, 1.0),
            shadow_ignore_window,
            border_angle_deg_per_sec: border_angle_deg_per_sec.max(0.0),
            window_states: BTreeMap::new(),
            exit_snapshots: Vec::new(),
        }
    }

    pub fn set_window_focus(&mut self, window_id: u64, focused: bool) {
        self.window_states
            .entry(window_id)
            .or_default()
            .set_focused(focused);
    }

    pub fn remove_window(&mut self, window_id: u64) {
        self.window_states.remove(&window_id);
    }

    pub fn window_state(&self, window_id: u64) -> Option<&FxWindowState> {
        self.window_states.get(&window_id)
    }

    /// Retains a destroyed layer surface for exit animation unless `no_anim` applies.
    pub fn capture_layer_exit(
        &mut self,
        namespace: String,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    ) -> bool {
        if self.tree.should_skip_layer_anim(&namespace) {
            return false;
        }
        let spec = self.tree.resolve(AnimNode::LayersOut);
        if !spec.enabled || spec.duration_ms == 0 {
            return false;
        }
        self.exit_snapshots.push(LayerExitSnapshot {
            namespace,
            x,
            y,
            width,
            height,
            elapsed_ms: 0.0,
            duration_ms: f64::from(spec.duration_ms),
        });
        true
    }

    pub fn step(&mut self, dt_secs: f64) {
        let rate = self.border_angle_deg_per_sec;
        for st in self.window_states.values_mut() {
            st.step(dt_secs, rate);
        }
        let dt_ms = dt_secs * 1000.0;
        self.exit_snapshots.retain_mut(|snap| snap.advance(dt_ms));
    }

    pub fn active_exit_snapshots(&self) -> &[LayerExitSnapshot] {
        &self.exit_snapshots
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_has_25_child_nodes_and_inherits_disabled_ancestor() {
        assert_eq!(AnimNode::ALL.len() - 1, AnimNode::CHILD_COUNT);
        let mut tree = AnimationTree::default();
        assert!(tree.resolve(AnimNode::FadeSwitch).enabled);
        assert!(tree.should_skip_layer_anim("lineside-picker"));
        assert!(!tree.should_skip_layer_anim("telegraph-popups"));

        tree.set_node(
            AnimNode::Fade,
            AnimSpec {
                enabled: false,
                duration_ms: 0,
                curve: Curve::Linear,
                style: String::new(),
                loop_anim: false,
            },
        );
        assert!(!tree.resolve(AnimNode::FadeLayersOut).enabled);
    }

    #[test]
    fn curves_and_styles_evaluate_cleanly() {
        assert_eq!(Curve::EASE.sample(0.0), 0.0);
        assert_eq!(Curve::EASE.sample(1.0), 1.0);
        assert!(Curve::OVERSHOT.sample(0.6) > 0.9);
        assert!(
            Curve::Spring {
                damping_ratio: 0.8,
                stiffness: 300.0
            }
            .sample(0.5)
                > 0.5
        );

        let w0 = WindowStyle::Popin { start_pct: 80.0 }.evaluate(0.0, 1000.0, 800.0);
        assert!((w0.scale_x - 0.8).abs() < 1e-6);
        let w1 = WindowStyle::Gnomed.evaluate(1.0, 1000.0, 800.0);
        assert!((w1.alpha - 1.0).abs() < 1e-6);

        let ws = WorkspaceStyle::SlideFadeVert { pct: 20.0 }.evaluate(0.0, 2560.0, 1440.0, 1.0);
        assert!((ws.offset_y - 288.0).abs() < 1e-6);
        let zoom = evaluate_zoom_factor(2.0, 1280.0, 720.0, 2560.0, 1440.0);
        assert!((zoom.scale_x - 2.0).abs() < 1e-6);
        assert!((zoom.offset_x + 1280.0).abs() < 1e-6);
    }

    #[test]
    fn focus_choreography_and_layer_exit_snapshots_work() {
        let mut fx = FxEngine {
            border_angle_deg_per_sec: 90.0,
            ..Default::default()
        };
        fx.set_window_focus(1, false);
        fx.step(0.5);
        let st = fx.window_state(1).unwrap();
        assert!(st.dim_amount > 0.0);
        assert!(st.opacity < 1.0);
        assert!((st.border_angle_deg - 45.0).abs() < 1e-6);

        assert!(!fx.capture_layer_exit("lineside-picker".into(), 0.0, 0.0, 400.0, 300.0));
        assert!(fx.capture_layer_exit("telegraph-popups".into(), 0.0, 0.0, 400.0, 100.0));
        assert_eq!(fx.active_exit_snapshots().len(), 1);
        fx.step(0.3);
        assert!(fx.active_exit_snapshots().is_empty());
    }

    #[test]
    fn embedded_shaders_declare_expected_uniforms_and_main() {
        for (src, uniform) in [
            (SHADER_SQUIRCLE_CLIP, "u_rounding_power"),
            (SHADER_BORDER_ANGLE, "u_border_angle"),
            (SHADER_SHADOW_IGNORE_WINDOW, "u_ignore_window"),
            (SHADER_BLUR_IGNORE_ALPHA, "u_ignore_alpha"),
        ] {
            assert!(src.contains("void main()"), "missing main() for {uniform}");
            assert!(src.contains(uniform), "missing uniform {uniform}");
        }
    }
}
