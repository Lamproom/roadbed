use std::io;

use calloop::{EventSource, Interest, LoopHandle};
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::sync::Fence as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::wayland::compositor::{add_blocker, with_states, Blocker, CompositorHandler as _};
use smithay::wayland::drm_syncobj::{DrmSyncPoint, DrmSyncobjCachedState};

use crate::niri::State;

#[derive(Debug, PartialEq, Eq)]
enum SyncobjPointCheck {
    Implicit,
    UseAcquire,
    Invalid,
}

fn classify_syncobj_pair(acquire: Option<(bool, u64)>, release: Option<u64>) -> SyncobjPointCheck {
    match (acquire, release) {
        (Some((same_timeline, acquire_pt)), Some(release_pt)) => {
            if same_timeline && release_pt <= acquire_pt {
                SyncobjPointCheck::Invalid
            } else {
                SyncobjPointCheck::UseAcquire
            }
        }
        (Some(_), None) | (None, Some(_)) => SyncobjPointCheck::Invalid,
        (None, None) => SyncobjPointCheck::Implicit,
    }
}

enum SyncobjCommitState {
    Implicit,
    UseAcquire(DrmSyncPoint),
    Invalid,
}

fn classify_syncobj_points(
    acquire: Option<DrmSyncPoint>,
    release: Option<&DrmSyncPoint>,
) -> SyncobjCommitState {
    let check = classify_syncobj_pair(
        acquire.as_ref().map(|a| {
            let same_timeline = release.is_some_and(|r| a.timeline() == r.timeline());
            (same_timeline, a.point())
        }),
        release.map(DrmSyncPoint::point),
    );
    match check {
        SyncobjPointCheck::Implicit => SyncobjCommitState::Implicit,
        SyncobjPointCheck::UseAcquire => SyncobjCommitState::UseAcquire(acquire.unwrap()),
        SyncobjPointCheck::Invalid => SyncobjCommitState::Invalid,
    }
}

pub(super) fn add_dmabuf_readiness_blocker(
    event_loop: &LoopHandle<'static, State>,
    surface: &WlSurface,
    dmabuf: Option<Dmabuf>,
) {
    add_dmabuf_readiness_blocker_with_ready_callback(event_loop, surface, dmabuf, |_| {});
}

pub(super) fn add_dmabuf_readiness_blocker_with_ready_callback<F>(
    event_loop: &LoopHandle<'static, State>,
    surface: &WlSurface,
    dmabuf: Option<Dmabuf>,
    on_blocker_ready: F,
) where
    F: FnMut(&mut State) + 'static,
{
    let Some(client) = surface.client() else {
        return;
    };
    let Some(dmabuf) = dmabuf else {
        return;
    };

    let syncobj_state = with_states(surface, |states| {
        let mut guard = states.cached_state.get::<DrmSyncobjCachedState>();
        let pending = guard.pending();
        classify_syncobj_points(
            pending.acquire_point.clone(),
            pending.release_point.as_ref(),
        )
    });

    match syncobj_state {
        SyncobjCommitState::Invalid => {
            // Smithay's drm_syncobj pre-commit hook posts the protocol error for this commit.
            return;
        }
        SyncobjCommitState::UseAcquire(acquire_point) => {
            if acquire_point.is_signaled() {
                return;
            }
            match acquire_point.generate_blocker() {
                Ok((blocker, source)) => {
                    if add_blocker_with_ready_callback(
                        event_loop,
                        surface,
                        client,
                        blocker,
                        source,
                        on_blocker_ready,
                    ) {
                        trace!("added DRM syncobj blocker");
                    }
                    return;
                }
                Err(err) => {
                    warn!(
                        "error generating DRM syncobj blocker, falling back to implicit dmabuf blocker: {err:?}"
                    );
                }
            }
        }
        SyncobjCommitState::Implicit => {}
    }

    let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ) else {
        return;
    };

    if add_blocker_with_ready_callback(
        event_loop,
        surface,
        client,
        blocker,
        source,
        on_blocker_ready,
    ) {
        trace!("added dmabuf blocker");
    }
}

fn add_blocker_with_ready_callback<S, F>(
    event_loop: &LoopHandle<'static, State>,
    surface: &WlSurface,
    client: Client,
    blocker: impl Blocker + Send + 'static,
    source: S,
    mut on_blocker_ready: F,
) -> bool
where
    S: EventSource<Event = (), Ret = Result<(), io::Error>> + 'static,
    F: FnMut(&mut State) + 'static,
{
    let Ok(_) = event_loop.insert_source(source, move |_, _, state| {
        on_blocker_ready(state);

        let display_handle = state.niri.display_handle.clone();
        state
            .client_compositor_state(&client)
            .blocker_cleared(state, &display_handle);

        Ok(())
    }) else {
        return false;
    };

    add_blocker(surface, blocker);
    true
}

#[cfg(test)]
mod tests {
    use super::{classify_syncobj_pair, SyncobjPointCheck};

    #[test]
    fn classify_syncobj_pair_handles_all_cases() {
        assert_eq!(
            classify_syncobj_pair(None, None),
            SyncobjPointCheck::Implicit
        );
        assert_eq!(
            classify_syncobj_pair(Some((true, 1)), None),
            SyncobjPointCheck::Invalid
        );
        assert_eq!(
            classify_syncobj_pair(None, Some(2)),
            SyncobjPointCheck::Invalid
        );
        assert_eq!(
            classify_syncobj_pair(Some((true, 5)), Some(5)),
            SyncobjPointCheck::Invalid
        );
        assert_eq!(
            classify_syncobj_pair(Some((true, 5)), Some(4)),
            SyncobjPointCheck::Invalid
        );
        assert_eq!(
            classify_syncobj_pair(Some((true, 5)), Some(6)),
            SyncobjPointCheck::UseAcquire
        );
        assert_eq!(
            classify_syncobj_pair(Some((false, 5)), Some(1)),
            SyncobjPointCheck::UseAcquire
        );
    }
}
