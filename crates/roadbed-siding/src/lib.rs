//! Offscreen Siding workspaces, synthetic frame pacing, and drawer coordination.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::Read;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

fn random_hex_96bit() -> String {
    let mut bytes = [0u8; 12];
    let mut file = File::open("/dev/urandom").expect("failed to open /dev/urandom");
    file.read_exact(&mut bytes)
        .expect("failed to read randomness from /dev/urandom");
    let mut out = String::with_capacity(24);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Validated target refresh rate for a Siding offscreen frame clock.
pub fn normalize_siding_hz(hz: u32) -> u32 {
    match hz {
        0..=37 => 30,
        38..=90 => 60,
        _ => 120,
    }
}

/// Single-use spawn token minted by `zlr_siding_manager_v1::issue_token` or IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidingToken {
    pub value: String,
    pub label: String,
    pub target_hz: u32,
    pub muted: bool,
    pub expires_unix_secs: u64,
    pub redeemed: bool,
}

/// Tracked window routed onto an offscreen Siding workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidingWindow {
    pub window_id: u64,
    pub label: String,
    pub app_id: String,
    pub title: String,
    pub real_pid: i32,
    pub target_hz: u32,
    pub muted: bool,
    pub frame_seq: u64,
}

/// Policy decision when a window requests focus or activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusDecision {
    Allow,
    BlockSidingSteal,
}

/// Per-window synthetic frame pacing tracker.
#[derive(Debug, Clone)]
struct FrameSlot {
    target_hz: u32,
    last_sent: Option<Instant>,
    seq: u64,
}

/// Manages offscreen Siding tokens, synthetic 30/60/120 Hz frame pacing, and
/// focus-steal immunity for automated game and browser windows.
#[derive(Debug, Clone)]
pub struct SidingEngine {
    pub enabled: bool,
    pub workspace_name: String,
    pub default_hz: u32,
    pub focus_steal_immunity: bool,
    pub token_ttl_secs: u64,
    tokens: HashMap<String, SidingToken>,
    windows: BTreeMap<u64, SidingWindow>,
    frame_slots: HashMap<u64, FrameSlot>,
    blocked_steals: u64,
}

impl Default for SidingEngine {
    fn default() -> Self {
        Self::new(true, String::from("10"), 60, true, 60)
    }
}

impl SidingEngine {
    pub fn new(
        enabled: bool,
        workspace_name: String,
        default_hz: u32,
        focus_steal_immunity: bool,
        token_ttl_secs: u64,
    ) -> Self {
        Self {
            enabled,
            workspace_name,
            default_hz: normalize_siding_hz(default_hz),
            focus_steal_immunity,
            token_ttl_secs: token_ttl_secs.max(5),
            tokens: HashMap::new(),
            windows: BTreeMap::new(),
            frame_slots: HashMap::new(),
            blocked_steals: 0,
        }
    }

    pub fn issue_token(
        &mut self,
        label: String,
        target_hz: Option<u32>,
        muted: bool,
        ttl_secs: Option<u64>,
    ) -> SidingToken {
        let now_secs = unix_secs_now();
        let ttl = ttl_secs.unwrap_or(self.token_ttl_secs).max(5);
        let value = format!("siding-{}", random_hex_96bit());
        let tok = SidingToken {
            value: value.clone(),
            label,
            target_hz: normalize_siding_hz(target_hz.unwrap_or(self.default_hz)),
            muted,
            expires_unix_secs: now_secs + ttl,
            redeemed: false,
        };
        self.tokens.insert(value, tok.clone());
        tok
    }

    /// Prunes expired unredeemed tokens and returns their token strings.
    pub fn prune_expired_at(&mut self, now_unix_secs: u64) -> Vec<String> {
        let mut expired = Vec::new();
        self.tokens.retain(|k, v| {
            if !v.redeemed && v.expires_unix_secs <= now_unix_secs {
                expired.push(k.clone());
                false
            } else {
                true
            }
        });
        expired
    }

    /// Attempts to redeem a single-use Siding spawn token.
    pub fn redeem_token_at(&mut self, value: &str, now_unix_secs: u64) -> Option<SidingToken> {
        let tok = self.tokens.get_mut(value)?;
        if tok.redeemed || tok.expires_unix_secs <= now_unix_secs {
            return None;
        }
        tok.redeemed = true;
        Some(tok.clone())
    }

    pub fn redeem_token(&mut self, value: &str) -> Option<SidingToken> {
        self.redeem_token_at(value, unix_secs_now())
    }

    /// Returns true if at least one unredeemed, unexpired spawn token exists.
    pub fn has_pending_tokens(&self) -> bool {
        let now = unix_secs_now();
        self.tokens
            .values()
            .any(|tok| !tok.redeemed && tok.expires_unix_secs > now)
    }

    /// Returns true if `value` refers to an unredeemed, unexpired spawn token.
    pub fn has_pending_token(&self, value: &str) -> bool {
        let now = unix_secs_now();
        self.tokens
            .get(value)
            .is_some_and(|tok| !tok.redeemed && tok.expires_unix_secs > now)
    }

    /// Registers a window on the Siding workspace with a synthetic frame clock.
    pub fn register_window(&mut self, mut win: SidingWindow) {
        win.target_hz = normalize_siding_hz(win.target_hz);
        let slot = FrameSlot {
            target_hz: win.target_hz,
            last_sent: None,
            seq: win.frame_seq,
        };
        self.frame_slots.insert(win.window_id, slot);
        self.windows.insert(win.window_id, win);
    }

    /// Updates a tracked Siding window's title/app_id/pid metadata.
    pub fn update_window_meta(&mut self, window_id: u64, app_id: String, title: String, pid: i32) {
        if let Some(win) = self.windows.get_mut(&window_id) {
            win.app_id = app_id;
            win.title = title;
            if pid > 0 {
                win.real_pid = pid;
            }
        }
    }

    pub fn remove_window(&mut self, window_id: u64) -> Option<SidingWindow> {
        self.frame_slots.remove(&window_id);
        self.windows.remove(&window_id)
    }

    pub fn set_window_hz(&mut self, window_id: u64, hz: u32) -> bool {
        let hz = normalize_siding_hz(hz);
        if let (Some(win), Some(slot)) = (
            self.windows.get_mut(&window_id),
            self.frame_slots.get_mut(&window_id),
        ) {
            win.target_hz = hz;
            slot.target_hz = hz;
            true
        } else {
            false
        }
    }

    pub fn set_window_muted(&mut self, window_id: u64, muted: bool) -> bool {
        if let Some(win) = self.windows.get_mut(&window_id) {
            win.muted = muted;
            true
        } else {
            false
        }
    }

    pub fn is_siding_window(&self, window_id: u64) -> bool {
        self.windows.contains_key(&window_id)
    }

    pub fn windows(&self) -> Vec<SidingWindow> {
        self.windows.values().cloned().collect()
    }

    pub fn blocked_steals(&self) -> u64 {
        self.blocked_steals
    }

    /// Checks whether a focus or activation request for `window_id` should be
    /// blocked to protect the user's active workspace from Siding steals.
    pub fn check_focus_request(
        &mut self,
        window_id: u64,
        active_workspace_is_siding: bool,
    ) -> FocusDecision {
        if self.focus_steal_immunity
            && self.windows.contains_key(&window_id)
            && !active_workspace_is_siding
        {
            self.blocked_steals += 1;
            FocusDecision::BlockSidingSteal
        } else {
            FocusDecision::Allow
        }
    }

    /// Returns `(window_id, sequence, target_hz)` for every Siding window whose
    /// synthetic frame callback interval has elapsed as of `now`, excluding
    /// any window IDs in `skip_ids` (e.g. windows currently on a visible workspace).
    pub fn due_frame_ticks_excluding(
        &mut self,
        now: Instant,
        skip_ids: &std::collections::HashSet<u64>,
    ) -> Vec<(u64, u64, u32)> {
        let mut due = Vec::new();
        for (&window_id, slot) in &mut self.frame_slots {
            if skip_ids.contains(&window_id) {
                continue;
            }
            let interval = Duration::from_secs_f64(1.0 / f64::from(slot.target_hz));
            let ready = match slot.last_sent {
                None => true,
                Some(last) => now.saturating_duration_since(last) >= interval,
            };
            if ready {
                slot.last_sent = Some(now);
                slot.seq += 1;
                if let Some(win) = self.windows.get_mut(&window_id) {
                    win.frame_seq = slot.seq;
                }
                due.push((window_id, slot.seq, slot.target_hz));
            }
        }
        due
    }

    /// Returns `(window_id, sequence, target_hz)` for every Siding window whose
    /// synthetic frame callback interval has elapsed as of `now`.
    pub fn due_frame_ticks(&mut self, now: Instant) -> Vec<(u64, u64, u32)> {
        self.due_frame_ticks_excluding(now, &std::collections::HashSet::new())
    }

    /// Recommended poll interval for the compositor Calloop timer.
    pub fn next_timer_interval(&self) -> Duration {
        let max_hz = self
            .frame_slots
            .values()
            .map(|s| s.target_hz)
            .max()
            .unwrap_or(0);
        if max_hz == 0 {
            Duration::from_secs(1)
        } else {
            Duration::from_secs_f64((1.0 / f64::from(max_hz)).clamp(0.004, 0.25))
        }
    }
}

/// Bar edge relative to which a Lamproom drawer anchors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DrawerEdge {
    Top,
    Bottom,
    Left,
    Right,
}

/// Icon anchor specification passed via `zlr_drawer_surface_v1::set_anchor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchorSpec {
    pub edge: DrawerEdge,
    pub icon_x: i32,
    pub icon_y: i32,
    pub icon_width: i32,
    pub icon_height: i32,
    pub inset: i32,
    pub output_width: i32,
    pub output_height: i32,
    pub drawer_width: i32,
    pub drawer_height: i32,
}

/// Computed screen-local rectangle and scale origin for an anchored drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawerRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub origin_x: i32,
    pub origin_y: i32,
}

impl DrawerRect {
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.x + self.width && py >= self.y && py < self.y + self.height
    }
}

/// Computes an output-clamped drawer rectangle centered on the clicked bar icon.
pub fn compute_drawer_rect(spec: AnchorSpec) -> DrawerRect {
    const MARGIN: i32 = 8;
    let width = spec
        .drawer_width
        .max(1)
        .min((spec.output_width - MARGIN * 2).max(1));
    let height = spec
        .drawer_height
        .max(1)
        .min((spec.output_height - MARGIN * 2).max(1));
    let icon_cx = spec.icon_x + spec.icon_width / 2;
    let icon_cy = spec.icon_y + spec.icon_height / 2;

    let (raw_x, raw_y) = match spec.edge {
        DrawerEdge::Top => (
            icon_cx - width / 2,
            spec.icon_y + spec.icon_height + spec.inset,
        ),
        DrawerEdge::Bottom => (icon_cx - width / 2, spec.icon_y - spec.inset - height),
        DrawerEdge::Left => (
            spec.icon_x + spec.icon_width + spec.inset,
            icon_cy - height / 2,
        ),
        DrawerEdge::Right => (spec.icon_x - spec.inset - width, icon_cy - height / 2),
    };

    let max_x = (spec.output_width - width - MARGIN).max(MARGIN);
    let max_y = (spec.output_height - height - MARGIN).max(MARGIN);
    let x = raw_x.clamp(MARGIN, max_x);
    let y = raw_y.clamp(MARGIN, max_y);

    DrawerRect {
        x,
        y,
        width,
        height,
        origin_x: (icon_cx - x).clamp(0, width),
        origin_y: (icon_cy - y).clamp(0, height),
    }
}

/// Non-swallowing click-outside outcome: `forward_to_target` is always true.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickOutsideAction {
    pub dismissed_drawer: Option<String>,
    pub local_x: i32,
    pub local_y: i32,
    pub forward_to_target: bool,
}

/// Compositor-enforced single-drawer mutex with non-swallowing click-outside.
#[derive(Debug, Clone, Default)]
pub struct DrawerCoordinator {
    active_drawer: Option<String>,
    active_rect: Option<DrawerRect>,
    active_output_origin: (i32, i32),
    serial: u32,
}

impl DrawerCoordinator {
    /// Opens `drawer_id` with an output-local `rect` on the output at global
    /// `output_origin`, returning the displaced drawer id if one was open.
    pub fn open_drawer(
        &mut self,
        drawer_id: String,
        rect: DrawerRect,
        output_origin: (i32, i32),
    ) -> (u32, Option<String>) {
        self.serial = self.serial.wrapping_add(1);
        let displaced = self
            .active_drawer
            .replace(drawer_id.clone())
            .filter(|prev| prev != &drawer_id);
        self.active_rect = Some(rect);
        self.active_output_origin = output_origin;
        (self.serial, displaced)
    }

    /// Closes `drawer_id` if it currently holds the mutex.
    pub fn close_drawer(&mut self, drawer_id: &str) -> bool {
        if self.active_drawer.as_deref() == Some(drawer_id) {
            self.active_drawer = None;
            self.active_rect = None;
            self.active_output_origin = (0, 0);
            true
        } else {
            false
        }
    }

    pub fn active_drawer(&self) -> Option<&str> {
        self.active_drawer.as_deref()
    }

    pub fn active_rect(&self) -> Option<DrawerRect> {
        self.active_rect
    }

    pub fn active_output_origin(&self) -> (i32, i32) {
        self.active_output_origin
    }

    /// Dismisses the active drawer if global `(global_x, global_y)` lies outside
    /// its global rectangle while always forwarding the original pointer press.
    pub fn on_pointer_press(&mut self, global_x: i32, global_y: i32) -> ClickOutsideAction {
        let Some(rect) = self.active_rect else {
            return ClickOutsideAction {
                dismissed_drawer: None,
                local_x: global_x,
                local_y: global_y,
                forward_to_target: true,
            };
        };
        let (ox, oy) = self.active_output_origin;
        let local_x = global_x - ox;
        let local_y = global_y - oy;
        if rect.contains(local_x, local_y) {
            ClickOutsideAction {
                dismissed_drawer: None,
                local_x,
                local_y,
                forward_to_target: true,
            }
        } else {
            let dismissed = self.active_drawer.take();
            self.active_rect = None;
            self.active_output_origin = (0, 0);
            ClickOutsideAction {
                dismissed_drawer: dismissed,
                local_x,
                local_y,
                forward_to_target: true,
            }
        }
    }
}

fn unix_secs_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn siding_token_is_single_use_and_expires() {
        let mut engine = SidingEngine::default();
        let tok = engine.issue_token("godot-smoke".into(), Some(60), true, Some(10));
        let now = unix_secs_now();
        assert!(engine.has_pending_tokens());
        assert!(engine.has_pending_token(&tok.value));
        assert!(engine.redeem_token_at(&tok.value, now + 11).is_none());
        let first = engine.redeem_token_at(&tok.value, now).unwrap();
        assert_eq!(first.label, "godot-smoke");
        assert!(first.muted);
        assert!(!engine.has_pending_token(&tok.value));
        assert!(!engine.has_pending_tokens());
        assert!(engine.redeem_token_at(&tok.value, now).is_none());
    }

    #[test]
    fn expired_token_is_not_pending() {
        let mut engine = SidingEngine::default();
        let tok = engine.issue_token("expired".into(), Some(60), true, Some(5));
        engine.tokens.get_mut(&tok.value).unwrap().expires_unix_secs =
            unix_secs_now().saturating_sub(1);
        assert!(!engine.has_pending_token(&tok.value));
        assert!(!engine.has_pending_tokens());
    }

    #[test]
    fn synthetic_frame_pacer_fires_at_target_hz() {
        let mut engine = SidingEngine::default();
        engine.register_window(SidingWindow {
            window_id: 42,
            label: "bot".into(),
            app_id: "godot".into(),
            title: "Test".into(),
            real_pid: 1234,
            target_hz: 60,
            muted: true,
            frame_seq: 0,
        });
        let t0 = Instant::now();
        assert_eq!(engine.due_frame_ticks(t0), vec![(42, 1, 60)]);
        assert!(engine
            .due_frame_ticks(t0 + Duration::from_millis(5))
            .is_empty());
        assert_eq!(
            engine.due_frame_ticks(t0 + Duration::from_millis(18)),
            vec![(42, 2, 60)]
        );
    }

    #[test]
    fn focus_steal_immunity_blocks_siding_when_away() {
        let mut engine = SidingEngine::default();
        engine.register_window(SidingWindow {
            window_id: 7,
            label: "pw".into(),
            app_id: "chromium".into(),
            title: "Playwright".into(),
            real_pid: 99,
            target_hz: 30,
            muted: true,
            frame_seq: 0,
        });
        assert_eq!(
            engine.check_focus_request(7, false),
            FocusDecision::BlockSidingSteal
        );
        assert_eq!(engine.blocked_steals(), 1);
        assert_eq!(engine.check_focus_request(7, true), FocusDecision::Allow);
        assert_eq!(engine.check_focus_request(999, false), FocusDecision::Allow);
    }

    #[test]
    fn drawer_mutex_displaces_and_click_outside_never_swallows() {
        let mut coord = DrawerCoordinator::default();
        let rect_a = compute_drawer_rect(AnchorSpec {
            edge: DrawerEdge::Top,
            icon_x: 100,
            icon_y: 0,
            icon_width: 32,
            icon_height: 36,
            inset: 6,
            output_width: 2560,
            output_height: 1440,
            drawer_width: 360,
            drawer_height: 400,
        });
        assert_eq!(rect_a.x, 8);
        assert_eq!(rect_a.y, 42);
        let (_, displaced) = coord.open_drawer("roundhouse".into(), rect_a, (0, 0));
        assert!(displaced.is_none());

        let (_, displaced) = coord.open_drawer("switchyard".into(), rect_a, (2560, 0));
        assert_eq!(displaced.as_deref(), Some("roundhouse"));
        assert_eq!(coord.active_drawer(), Some("switchyard"));

        let inside = coord.on_pointer_press(2560 + rect_a.x + 10, rect_a.y + 10);
        assert!(inside.dismissed_drawer.is_none());
        assert_eq!(inside.local_x, rect_a.x + 10);
        assert!(inside.forward_to_target);

        let outside = coord.on_pointer_press(2560 + 2000, 900);
        assert_eq!(outside.dismissed_drawer.as_deref(), Some("switchyard"));
        assert_eq!(outside.local_x, 2000);
        assert!(outside.forward_to_target);
        assert!(coord.active_drawer().is_none());
    }
}
