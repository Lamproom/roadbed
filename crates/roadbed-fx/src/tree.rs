//! 25-node Hyprland-parity hierarchical animation tree, curves, and `no_anim` rules.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

/// Every node in the 25-node hierarchical motion configuration tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AnimNode {
    Global,
    Windows,
    WindowsIn,
    WindowsOut,
    WindowsMove,
    Layers,
    LayersIn,
    LayersOut,
    Fade,
    FadeIn,
    FadeOut,
    FadeSwitch,
    FadeShadow,
    FadeDim,
    FadeLayers,
    FadeLayersIn,
    FadeLayersOut,
    Border,
    BorderAngle,
    Workspaces,
    WorkspacesIn,
    WorkspacesOut,
    SpecialWorkspace,
    SpecialWorkspaceIn,
    SpecialWorkspaceOut,
    ZoomFactor,
}

impl AnimNode {
    pub const ALL: [AnimNode; 26] = [
        Self::Global,
        Self::Windows,
        Self::WindowsIn,
        Self::WindowsOut,
        Self::WindowsMove,
        Self::Layers,
        Self::LayersIn,
        Self::LayersOut,
        Self::Fade,
        Self::FadeIn,
        Self::FadeOut,
        Self::FadeSwitch,
        Self::FadeShadow,
        Self::FadeDim,
        Self::FadeLayers,
        Self::FadeLayersIn,
        Self::FadeLayersOut,
        Self::Border,
        Self::BorderAngle,
        Self::Workspaces,
        Self::WorkspacesIn,
        Self::WorkspacesOut,
        Self::SpecialWorkspace,
        Self::SpecialWorkspaceIn,
        Self::SpecialWorkspaceOut,
        Self::ZoomFactor,
    ];

    /// Non-root nodes count (25 child nodes beneath `global`).
    pub const CHILD_COUNT: usize = 25;

    pub fn parent(self) -> Option<AnimNode> {
        match self {
            Self::Global => None,
            Self::Windows
            | Self::Layers
            | Self::Fade
            | Self::Border
            | Self::BorderAngle
            | Self::Workspaces
            | Self::SpecialWorkspace
            | Self::ZoomFactor => Some(Self::Global),
            Self::WindowsIn | Self::WindowsOut | Self::WindowsMove => Some(Self::Windows),
            Self::LayersIn | Self::LayersOut => Some(Self::Layers),
            Self::FadeIn
            | Self::FadeOut
            | Self::FadeSwitch
            | Self::FadeShadow
            | Self::FadeDim
            | Self::FadeLayers => Some(Self::Fade),
            Self::FadeLayersIn | Self::FadeLayersOut => Some(Self::FadeLayers),
            Self::WorkspacesIn | Self::WorkspacesOut => Some(Self::Workspaces),
            Self::SpecialWorkspaceIn | Self::SpecialWorkspaceOut => Some(Self::SpecialWorkspace),
        }
    }
}

/// Easing curve driving an animation node.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Curve {
    Linear,
    CubicBezier { x1: f64, y1: f64, x2: f64, y2: f64 },
    Spring { damping_ratio: f64, stiffness: f64 },
}

impl Curve {
    pub const EASE: Self = Self::CubicBezier {
        x1: 0.25,
        y1: 0.1,
        x2: 0.25,
        y2: 1.0,
    };
    pub const OVERSHOT: Self = Self::CubicBezier {
        x1: 0.05,
        y1: 0.9,
        x2: 0.1,
        y2: 1.05,
    };
    pub const SNAPPY: Self = Self::CubicBezier {
        x1: 0.16,
        y1: 1.0,
        x2: 0.3,
        y2: 1.0,
    };

    /// Evaluates progress `t` in `[0.0, 1.0]`.
    pub fn sample(self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::CubicBezier { x1, y1, x2, y2 } => eval_cubic_bezier(x1, y1, x2, y2, t),
            Self::Spring {
                damping_ratio,
                stiffness,
            } => eval_spring(damping_ratio.max(0.05), stiffness.max(1.0), t),
        }
    }
}

fn bezier_coord(p1: f64, p2: f64, u: f64) -> f64 {
    let inv = 1.0 - u;
    3.0 * inv * inv * u * p1 + 3.0 * inv * u * u * p2 + u * u * u
}

fn eval_cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    // Bisection converges reliably for all monotonic and overshooting CSS curves.
    let mut lo = 0.0;
    let mut hi = 1.0;
    for _ in 0..16 {
        let mid = 0.5 * (lo + hi);
        if bezier_coord(x1, x2, mid) < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    bezier_coord(y1, y2, 0.5 * (lo + hi))
}

fn eval_spring(zeta: f64, stiffness: f64, t: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let omega = stiffness.sqrt() * 0.45;
    let s = t * 1.0;
    if zeta < 1.0 {
        let wd = omega * (1.0 - zeta * zeta).sqrt();
        let env = (-zeta * omega * s).exp();
        1.0 - env * ((wd * s).cos() + (zeta * omega / wd) * (wd * s).sin())
    } else {
        let env = (-omega * s).exp();
        1.0 - env * (1.0 + omega * s)
    }
}

/// Configuration for one animation tree node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnimSpec {
    pub enabled: bool,
    pub duration_ms: u32,
    pub curve: Curve,
    pub style: String,
    pub loop_anim: bool,
}

/// Hierarchical motion tree with inheritance and per-namespace `no_anim` rules.
#[derive(Debug, Clone)]
pub struct AnimationTree {
    pub enabled: bool,
    nodes: BTreeMap<AnimNode, AnimSpec>,
    no_anim_namespaces: HashSet<String>,
    no_anim_windows: HashSet<String>,
}

impl Default for AnimationTree {
    fn default() -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert(
            AnimNode::Global,
            AnimSpec {
                enabled: true,
                duration_ms: 400,
                curve: Curve::EASE,
                style: String::new(),
                loop_anim: false,
            },
        );
        nodes.insert(
            AnimNode::WindowsIn,
            AnimSpec {
                enabled: true,
                duration_ms: 360,
                curve: Curve::EASE,
                style: String::from("popin 80%"),
                loop_anim: false,
            },
        );
        nodes.insert(
            AnimNode::WindowsOut,
            AnimSpec {
                enabled: true,
                duration_ms: 280,
                curve: Curve::EASE,
                style: String::from("popin 80%"),
                loop_anim: false,
            },
        );
        nodes.insert(
            AnimNode::LayersIn,
            AnimSpec {
                enabled: true,
                duration_ms: 240,
                curve: Curve::SNAPPY,
                style: String::from("slide"),
                loop_anim: false,
            },
        );
        nodes.insert(
            AnimNode::LayersOut,
            AnimSpec {
                enabled: true,
                duration_ms: 200,
                curve: Curve::EASE,
                style: String::from("fade"),
                loop_anim: false,
            },
        );
        nodes.insert(
            AnimNode::Workspaces,
            AnimSpec {
                enabled: true,
                duration_ms: 400,
                curve: Curve::EASE,
                style: String::from("slide"),
                loop_anim: false,
            },
        );
        nodes.insert(
            AnimNode::SpecialWorkspace,
            AnimSpec {
                enabled: true,
                duration_ms: 320,
                curve: Curve::SNAPPY,
                style: String::from("slidevert"),
                loop_anim: false,
            },
        );
        nodes.insert(
            AnimNode::BorderAngle,
            AnimSpec {
                enabled: false,
                duration_ms: 3000,
                curve: Curve::Linear,
                style: String::from("loop"),
                loop_anim: true,
            },
        );
        let mut no_anim_namespaces = HashSet::new();
        no_anim_namespaces.insert(String::from("lineside-picker"));
        Self {
            enabled: true,
            nodes,
            no_anim_namespaces,
            no_anim_windows: HashSet::new(),
        }
    }
}

impl AnimationTree {
    pub fn set_node(&mut self, node: AnimNode, spec: AnimSpec) {
        self.nodes.insert(node, spec);
    }

    pub fn set_no_anim_namespaces(&mut self, namespaces: Vec<String>) {
        self.no_anim_namespaces = namespaces.into_iter().collect();
    }

    pub fn set_no_anim_windows(&mut self, app_ids: Vec<String>) {
        self.no_anim_windows = app_ids.into_iter().collect();
    }

    pub fn should_skip_layer_anim(&self, namespace: &str) -> bool {
        !self.enabled || self.no_anim_namespaces.contains(namespace)
    }

    pub fn should_skip_window_anim(&self, app_id: &str) -> bool {
        !self.enabled || self.no_anim_windows.contains(app_id)
    }

    pub fn no_anim_namespaces(&self) -> Vec<String> {
        let mut out: Vec<String> = self.no_anim_namespaces.iter().cloned().collect();
        out.sort();
        out
    }

    /// Walks up the parent chain until an explicitly configured node is found.
    pub fn resolve(&self, node: AnimNode) -> AnimSpec {
        let mut cur = Some(node);
        let mut ancestor_disabled = false;
        // If any ancestor is explicitly disabled, child inherits disabled state.
        let mut check = node.parent();
        while let Some(p) = check {
            if let Some(spec) = self.nodes.get(&p) {
                if !spec.enabled {
                    ancestor_disabled = true;
                    break;
                }
            }
            check = p.parent();
        }
        while let Some(n) = cur {
            if let Some(spec) = self.nodes.get(&n) {
                let mut resolved = spec.clone();
                if !self.enabled || ancestor_disabled {
                    resolved.enabled = false;
                }
                return resolved;
            }
            cur = n.parent();
        }
        AnimSpec {
            enabled: false,
            duration_ms: 0,
            curve: Curve::Linear,
            style: String::new(),
            loop_anim: false,
        }
    }
}
