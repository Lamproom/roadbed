//! Project and Waybill-bound Track registry and session profile orchestration.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Status lamp shown on Gantry / Concourse for a Track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LampState {
    #[default]
    Idle,
    Active,
    Warn,
    Alarm,
    Ok,
}

impl LampState {
    pub fn as_u32(self) -> u32 {
        match self {
            Self::Idle => 0,
            Self::Active => 1,
            Self::Warn => 2,
            Self::Alarm => 3,
            Self::Ok => 4,
        }
    }

    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::Active,
            2 => Self::Warn,
            3 => Self::Alarm,
            4 => Self::Ok,
            _ => Self::Idle,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Active => "active",
            Self::Warn => "warn",
            Self::Alarm => "alarm",
            Self::Ok => "ok",
        }
    }
}

/// One repo or Waybill-bound Track grouping workspaces and status lamps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub name: String,
    pub project: String,
    pub repo_path: String,
    pub workspace_ids: Vec<String>,
    pub lamp: LampState,
    pub active: bool,
}

/// Valid session profiles accepted by `roadbed` and `depot`.
pub const VALID_PROFILES: &[&str] = &["desk", "game", "safe"];

/// Registry of named Tracks and active session profile.
#[derive(Debug, Clone)]
pub struct TrackRegistry {
    pub enabled: bool,
    profile: String,
    tracks: BTreeMap<String, Track>,
    active_track_id: Option<String>,
}

impl Default for TrackRegistry {
    fn default() -> Self {
        Self::new(true, "desk")
    }
}

impl TrackRegistry {
    pub fn new(enabled: bool, default_profile: &str) -> Self {
        let profile = if VALID_PROFILES.contains(&default_profile) {
            default_profile.to_owned()
        } else {
            String::from("desk")
        };
        Self {
            enabled,
            profile,
            tracks: BTreeMap::new(),
            active_track_id: None,
        }
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }

    pub fn set_profile(&mut self, profile: &str) -> Result<String, String> {
        let norm = profile.trim().to_ascii_lowercase();
        if !VALID_PROFILES.contains(&norm.as_str()) {
            return Err(format!(
                "invalid profile '{profile}' (expected desk, game, or safe)"
            ));
        }
        self.profile = norm.clone();
        Ok(norm)
    }

    pub fn upsert_track(&mut self, id: String, name: String, project: String, repo_path: String) {
        let is_active = self.active_track_id.as_deref() == Some(id.as_str());
        let existing = self.tracks.get(&id).cloned();
        let track = Track {
            id: id.clone(),
            name,
            project,
            repo_path,
            workspace_ids: existing
                .as_ref()
                .map(|t| t.workspace_ids.clone())
                .unwrap_or_default(),
            lamp: existing.map(|t| t.lamp).unwrap_or(LampState::Idle),
            active: is_active,
        };
        self.tracks.insert(id, track);
    }

    pub fn activate_track(&mut self, id: &str) -> bool {
        if !self.tracks.contains_key(id) {
            return false;
        }
        for (k, track) in &mut self.tracks {
            track.active = k == id;
        }
        self.active_track_id = Some(id.to_owned());
        true
    }

    pub fn set_lamp(&mut self, id: &str, lamp: LampState) -> bool {
        if let Some(track) = self.tracks.get_mut(id) {
            track.lamp = lamp;
            true
        } else {
            false
        }
    }

    pub fn tracks(&self) -> Vec<Track> {
        self.tracks.values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_lifecycle_and_profile_validation() {
        let mut reg = TrackRegistry::default();
        reg.upsert_track(
            "roadbed".into(),
            "Roadbed".into(),
            "roadbed".into(),
            "/home/nate/Sites/roadbed".into(),
        );
        assert!(reg.activate_track("roadbed"));
        assert!(reg.set_lamp("roadbed", LampState::Active));
        assert!(!reg.activate_track("missing"));
        let tracks = reg.tracks();
        assert_eq!(tracks.len(), 1);
        assert!(tracks[0].active);
        assert_eq!(tracks[0].lamp, LampState::Active);

        assert_eq!(reg.set_profile("game").unwrap(), "game");
        assert!(reg.set_profile("bogus").is_err());
        assert_eq!(reg.profile(), "game");
    }
}
