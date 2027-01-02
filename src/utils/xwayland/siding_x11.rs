//! Background X11 observer for resolving XWayland client PIDs and Siding tokens.
//!
//! All `x11rb` calls live strictly on a dedicated background thread so the
//! compositor main loop never blocks on `Xwayland` (avoiding A->B / B->A
//! deadlocks while `Xwayland` is a Wayland client of Roadbed).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, Window,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

const PENDING_WINDOW_TTL: Duration = Duration::from_secs(5);
const CONNECT_RETRY_INTERVAL: Duration = Duration::from_millis(25);
const CONNECT_MAX_ATTEMPTS: u32 = 200;

/// Candidate X11 window whose owning process holds a `ROADBED_SIDING_TOKEN`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct X11SidingCandidate {
    pub classes: Vec<String>,
    pub pid: i32,
    pub token: String,
}

#[derive(Debug, Clone)]
struct X11WindowEntry {
    classes: Vec<String>,
    pid: i32,
    seq: u64,
}

/// In-memory index mapping X11 window IDs to their `WM_CLASS` strings and `_NET_WM_PID`.
#[derive(Debug, Default)]
pub struct X11PidIndex {
    entries: HashMap<u32, X11WindowEntry>,
    next_seq: u64,
}

impl X11PidIndex {
    pub fn upsert(&mut self, xwin: u32, classes: Vec<String>, pid: i32) {
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        self.entries
            .insert(xwin, X11WindowEntry { classes, pid, seq });
    }

    pub fn remove(&mut self, xwin: u32) {
        self.entries.remove(&xwin);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Returns unique PIDs (`> 0`) for windows matching `app_id`, newest first.
    pub fn pids_for_class(&self, app_id: &str) -> Vec<i32> {
        let mut matches: Vec<(u64, i32)> = self
            .entries
            .values()
            .filter(|e| e.pid > 0 && e.classes.iter().any(|c| c == app_id))
            .map(|e| (e.seq, e.pid))
            .collect();
        matches.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (_, pid) in matches {
            if seen.insert(pid) {
                out.push(pid);
            }
        }
        out
    }
}

/// Thread-safe handle shared with the `xwayland-satellite` spawner and X11 observer.
#[derive(Debug, Clone, Default)]
pub struct X11SidingHandle {
    pids: Arc<Mutex<X11PidIndex>>,
    satellite_pid: Arc<AtomicI32>,
}

impl X11SidingHandle {
    pub fn set_satellite_pid(&self, pid: i32) {
        self.satellite_pid.store(pid, Ordering::Relaxed);
    }

    pub fn upsert(&self, xwin: u32, classes: Vec<String>, pid: i32) {
        if let Ok(mut idx) = self.pids.lock() {
            idx.upsert(xwin, classes, pid);
        }
    }

    pub fn remove(&self, xwin: u32) {
        if let Ok(mut idx) = self.pids.lock() {
            idx.remove(xwin);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut idx) = self.pids.lock() {
            idx.clear();
        }
    }
}

/// Compositor-owned tracker for XWayland PID resolution and late-arrival window matching.
#[derive(Debug, Default)]
pub struct X11SidingTracker {
    pids: Arc<Mutex<X11PidIndex>>,
    satellite_pid: Arc<AtomicI32>,
    pending_windows: Vec<(u64, String, Instant)>,
}

impl X11SidingTracker {
    pub fn handle(&self) -> X11SidingHandle {
        X11SidingHandle {
            pids: Arc::clone(&self.pids),
            satellite_pid: Arc::clone(&self.satellite_pid),
        }
    }

    pub fn set_satellite_pid(&self, pid: i32) {
        self.satellite_pid.store(pid, Ordering::Relaxed);
    }

    pub fn is_satellite_pid(&self, pid: i32) -> bool {
        if pid <= 0 {
            return false;
        }
        let sat = self.satellite_pid.load(Ordering::Relaxed);
        if sat > 0 && pid == sat {
            return true;
        }
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .map(|c| c.starts_with("xwayland-satel"))
            .unwrap_or(false)
    }

    pub fn upsert(&self, xwin: u32, classes: Vec<String>, pid: i32) {
        if let Ok(mut idx) = self.pids.lock() {
            idx.upsert(xwin, classes, pid);
        }
    }

    pub fn pids_for_class(&self, app_id: &str) -> Vec<i32> {
        self.pids
            .lock()
            .map(|idx| idx.pids_for_class(app_id))
            .unwrap_or_default()
    }

    pub fn record_pending_window(&mut self, window_id: u64, app_id: String) {
        self.prune_pending();
        self.pending_windows.retain(|(id, _, _)| *id != window_id);
        self.pending_windows
            .push((window_id, app_id, Instant::now()));
    }

    pub fn remove_pending_window(&mut self, window_id: u64) {
        self.pending_windows.retain(|(id, _, _)| *id != window_id);
    }

    pub fn take_matching_pending_window(&mut self, classes: &[String]) -> Option<u64> {
        self.prune_pending();
        let pos = self
            .pending_windows
            .iter()
            .rposition(|(_, app_id, _)| classes.iter().any(|c| c == app_id))?;
        Some(self.pending_windows.remove(pos).0)
    }

    fn prune_pending(&mut self) {
        let now = Instant::now();
        self.pending_windows.retain(|(_, _, seen_at)| {
            now.saturating_duration_since(*seen_at) <= PENDING_WINDOW_TTL
        });
    }
}

/// Reads `ROADBED_SIDING_TOKEN` from `/proc/<pid>/environ` if present and non-empty.
pub fn read_siding_token_from_proc(pid: i32) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    let raw = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    for entry in raw.split(|&b| b == 0) {
        if let Some(val) = entry.strip_prefix(b"ROADBED_SIDING_TOKEN=") {
            let s = std::str::from_utf8(val).ok()?.trim();
            if !s.is_empty() {
                return Some(s.to_owned());
            }
        }
    }
    None
}

/// Splits a raw `WM_CLASS` byte slice into non-empty instance/class strings.
pub fn parse_wm_class(raw: &[u8]) -> Vec<String> {
    raw.split(|&b| b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect()
}

fn parse_net_wm_pid(raw: &[u8], format: u8) -> i32 {
    if format != 32 || raw.len() < 4 {
        return 0;
    }
    let val = u32::from_ne_bytes([raw[0], raw[1], raw[2], raw[3]]);
    i32::try_from(val).ok().filter(|&p| p > 0).unwrap_or(0)
}

/// Spawns a background X11 observer thread that tracks top-level X11 windows
/// and notifies `on_candidate` whenever a window exposes a `ROADBED_SIDING_TOKEN`.
pub fn spawn_observer(
    display_name: String,
    handle: X11SidingHandle,
    alive: Arc<AtomicBool>,
    on_candidate: impl Fn(X11SidingCandidate) + Send + 'static,
) {
    let res = thread::Builder::new()
        .name("Xwl-s Siding".to_owned())
        .spawn(move || run_observer(&display_name, &handle, &alive, &on_candidate));
    if let Err(err) = res {
        warn!("error spawning X11 Siding observer thread: {err:?}");
    }
}

fn connect_with_retry(display_name: &str, alive: &AtomicBool) -> Option<(RustConnection, Window)> {
    for _ in 0..CONNECT_MAX_ATTEMPTS {
        if !alive.load(Ordering::Relaxed) {
            return None;
        }
        match RustConnection::connect(Some(display_name)) {
            Ok((conn, screen_num)) => {
                let root = conn.setup().roots.get(screen_num).map(|s| s.root);
                if let Some(root) = root {
                    return Some((conn, root));
                }
                return None;
            }
            Err(_) => {
                thread::sleep(CONNECT_RETRY_INTERVAL);
            }
        }
    }
    warn!("X11 Siding observer timed out connecting to {display_name}");
    None
}

fn run_observer(
    display_name: &str,
    handle: &X11SidingHandle,
    alive: &AtomicBool,
    on_candidate: &impl Fn(X11SidingCandidate),
) {
    let Some((conn, root)) = connect_with_retry(display_name, alive) else {
        return;
    };

    let Ok(pid_cookie) = conn.intern_atom(false, b"_NET_WM_PID") else {
        return;
    };
    let Ok(pid_reply) = pid_cookie.reply() else {
        return;
    };
    let net_wm_pid: Atom = pid_reply.atom;
    let wm_class: Atom = AtomEnum::WM_CLASS.into();

    let root_aux = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
    if conn.change_window_attributes(root, &root_aux).is_err() {
        return;
    }

    let mut emitted: HashMap<Window, (i32, String)> = HashMap::new();

    if let Ok(tree_cookie) = conn.query_tree(root) {
        if let Ok(tree) = tree_cookie.reply() {
            for win in tree.children {
                subscribe_and_refresh(
                    &conn,
                    win,
                    wm_class,
                    net_wm_pid,
                    handle,
                    &mut emitted,
                    on_candidate,
                );
            }
        }
    }

    let _ = conn.flush();

    while alive.load(Ordering::Relaxed) {
        let event = match conn.wait_for_event() {
            Ok(ev) => ev,
            Err(_) => break,
        };
        match event {
            Event::CreateNotify(ev) => {
                subscribe_and_refresh(
                    &conn,
                    ev.window,
                    wm_class,
                    net_wm_pid,
                    handle,
                    &mut emitted,
                    on_candidate,
                );
            }
            Event::MapNotify(ev) => {
                subscribe_and_refresh(
                    &conn,
                    ev.window,
                    wm_class,
                    net_wm_pid,
                    handle,
                    &mut emitted,
                    on_candidate,
                );
            }
            Event::ReparentNotify(ev) if ev.parent == root => {
                subscribe_and_refresh(
                    &conn,
                    ev.window,
                    wm_class,
                    net_wm_pid,
                    handle,
                    &mut emitted,
                    on_candidate,
                );
            }
            Event::PropertyNotify(ev) if ev.atom == wm_class || ev.atom == net_wm_pid => {
                refresh_window(
                    &conn,
                    ev.window,
                    wm_class,
                    net_wm_pid,
                    handle,
                    &mut emitted,
                    on_candidate,
                );
            }
            Event::DestroyNotify(ev) => {
                handle.remove(ev.window);
                emitted.remove(&ev.window);
            }
            _ => {}
        }
    }

    handle.clear();
}

fn subscribe_and_refresh(
    conn: &RustConnection,
    win: Window,
    wm_class: Atom,
    net_wm_pid: Atom,
    handle: &X11SidingHandle,
    emitted: &mut HashMap<Window, (i32, String)>,
    on_candidate: &impl Fn(X11SidingCandidate),
) {
    let aux = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    if let Ok(cookie) = conn.change_window_attributes(win, &aux) {
        let _ = cookie.check();
    }
    refresh_window(
        conn,
        win,
        wm_class,
        net_wm_pid,
        handle,
        emitted,
        on_candidate,
    );
}

fn refresh_window(
    conn: &RustConnection,
    win: Window,
    wm_class: Atom,
    net_wm_pid: Atom,
    handle: &X11SidingHandle,
    emitted: &mut HashMap<Window, (i32, String)>,
    on_candidate: &impl Fn(X11SidingCandidate),
) {
    let class_cookie = conn.get_property(false, win, wm_class, AtomEnum::STRING, 0, 256);
    let pid_cookie = conn.get_property(false, win, net_wm_pid, AtomEnum::CARDINAL, 0, 4);

    let classes = class_cookie
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| parse_wm_class(&r.value))
        .unwrap_or_default();
    let pid = pid_cookie
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| parse_net_wm_pid(&r.value, r.format))
        .unwrap_or(0);

    if classes.is_empty() && pid == 0 {
        handle.remove(win);
        return;
    }

    handle.upsert(win, classes.clone(), pid);

    if !classes.is_empty() && pid > 0 {
        if let Some(token) = read_siding_token_from_proc(pid) {
            let key = (pid, token.clone());
            if emitted.get(&win) != Some(&key) {
                emitted.insert(win, key);
                on_candidate(X11SidingCandidate {
                    classes,
                    pid,
                    token,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_wm_class_splits_nul_and_drops_empty() {
        assert_eq!(
            parse_wm_class(b"Godot_Engine\0Saltspire\0"),
            vec!["Godot_Engine", "Saltspire"]
        );
        assert!(parse_wm_class(b"\0\0").is_empty());
        assert_eq!(parse_wm_class(b"Solo"), vec!["Solo"]);
    }

    #[test]
    fn pid_index_orders_newest_first_dedups_and_cleans_up() {
        let mut idx = X11PidIndex::default();
        idx.upsert(1, vec!["Godot_Engine".into(), "Saltspire".into()], 100);
        idx.upsert(2, vec!["Saltspire".into()], 200);
        idx.upsert(3, vec!["Saltspire".into()], 100);
        assert_eq!(idx.pids_for_class("Saltspire"), vec![100, 200]);
        idx.remove(3);
        assert_eq!(idx.pids_for_class("Saltspire"), vec![200, 100]);
        idx.clear();
        assert!(idx.pids_for_class("Saltspire").is_empty());
    }

    #[test]
    fn pending_window_matches_newest_and_removes() {
        let mut tracker = X11SidingTracker::default();
        tracker.record_pending_window(10, "Saltspire".into());
        tracker.record_pending_window(11, "Other".into());
        tracker.record_pending_window(12, "Saltspire".into());
        tracker.remove_pending_window(12);
        assert_eq!(
            tracker.take_matching_pending_window(&["Godot_Engine".into(), "Saltspire".into()]),
            Some(10)
        );
        assert_eq!(
            tracker.take_matching_pending_window(&["Saltspire".into()]),
            None
        );
    }
}
