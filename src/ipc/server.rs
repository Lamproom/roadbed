use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::{env, io, process};

use anyhow::{bail, Context};
use async_channel::{Receiver, Sender, TrySendError};
use calloop::futures::Scheduler;
use calloop::io::Async;
use futures_util::io::{AsyncReadExt, BufReader};
use futures_util::{select_biased, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, FutureExt as _};
use niri_config::OutputName;
use niri_ipc::state::{EventStreamState, EventStreamStatePart as _};
use niri_ipc::{
    Action, Event, KeyboardLayouts, OutputConfigChanged, Overview, Reply, Request, Response,
    Timestamp, WindowLayout, Workspace,
};
use smithay::backend::input::InputTime;
use smithay::desktop::layer_map_for_output;
use smithay::input::pointer::{
    CursorIcon, CursorImageStatus, Focus, GrabStartData as PointerGrabStartData,
};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};
use smithay::reexports::rustix::fs::unlink;
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::shell::wlr_layer::{KeyboardInteractivity, Layer};

use crate::backend::IpcOutputMap;
use crate::handlers::image_copy_capture::{source_mapped_id, source_output};
use crate::input::pick_window_grab::PickWindowGrab;
use crate::layout::workspace::WorkspaceId;
use crate::niri::State;
use crate::utils::{get_credentials_for_surface, version, with_toplevel_role};
use crate::window::Mapped;

// If an event stream client fails to read events fast enough that we accumulate more than this
// number in our buffer, we drop that event stream client.
const EVENT_STREAM_BUFFER_SIZE: usize = 64;

pub struct IpcServer {
    /// Path to the IPC socket.
    ///
    /// This is `None` when creating `IpcServer` without a socket.
    pub socket_path: Option<PathBuf>,
    event_streams: Rc<RefCell<Vec<EventStreamSender>>>,
    event_stream_state: Rc<RefCell<EventStreamState>>,
}

struct ClientCtx {
    event_loop: LoopHandle<'static, State>,
    scheduler: Scheduler<()>,
    ipc_outputs: Arc<Mutex<IpcOutputMap>>,
    event_streams: Rc<RefCell<Vec<EventStreamSender>>>,
    event_stream_state: Rc<RefCell<EventStreamState>>,
}

struct EventStreamClient {
    events: Receiver<Event>,
    disconnect: Receiver<()>,
    write: Box<dyn AsyncWrite + Unpin>,
}

struct EventStreamSender {
    events: Sender<Event>,
    disconnect: Sender<()>,
}

impl IpcServer {
    pub fn start(
        event_loop: &LoopHandle<'static, State>,
        wayland_socket_name: Option<&OsStr>,
    ) -> anyhow::Result<Self> {
        let _span = tracy_client::span!("Ipc::start");

        let socket_path = if let Some(wayland_socket_name) = wayland_socket_name {
            let wayland_socket_name = wayland_socket_name.to_string_lossy();
            let socket_name = format!("niri.{wayland_socket_name}.{}.sock", process::id());
            let mut socket_path = socket_dir()?;
            socket_path.push(socket_name);

            let listener = UnixListener::bind(&socket_path).context("error binding socket")?;
            listener
                .set_nonblocking(true)
                .context("error setting socket to non-blocking")?;

            let source = Generic::new(listener, Interest::READ, Mode::Level);
            event_loop
                .insert_source(source, |_, socket, state| {
                    match socket.accept() {
                        Ok((stream, _)) => on_new_ipc_client(state, stream),
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                        Err(e) => return Err(e),
                    }

                    Ok(PostAction::Continue)
                })
                .unwrap();

            Some(socket_path)
        } else {
            None
        };

        Ok(Self {
            socket_path,
            event_streams: Rc::new(RefCell::new(Vec::new())),
            event_stream_state: Rc::new(RefCell::new(EventStreamState::default())),
        })
    }

    fn send_event(&self, event: Event) {
        let mut streams = self.event_streams.borrow_mut();
        let mut to_remove = Vec::new();
        for (idx, stream) in streams.iter_mut().enumerate() {
            match stream.events.try_send(event.clone()) {
                Ok(()) => (),
                Err(TrySendError::Closed(_)) => to_remove.push(idx),
                Err(TrySendError::Full(_)) => {
                    warn!(
                        "disconnecting IPC event stream client \
                         because it is reading events too slowly"
                    );
                    to_remove.push(idx);
                }
            }
        }

        for idx in to_remove.into_iter().rev() {
            let stream = streams.swap_remove(idx);
            let _ = stream.disconnect.send_blocking(());
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        if let Some(socket_path) = &self.socket_path {
            let _ = unlink(socket_path);
        }
    }
}

fn socket_dir() -> anyhow::Result<PathBuf> {
    // Follows the logic in ListeningSocket::bind().
    let runtime_dir = env::var_os("XDG_RUNTIME_DIR").context("$XDG_RUNTIME_DIR is not set")?;
    let runtime_dir = PathBuf::from(runtime_dir);
    if !runtime_dir.is_absolute() {
        bail!("$XDG_RUNTIME_DIR is not absolute: {runtime_dir:?}");
    }
    Ok(runtime_dir)
}

fn on_new_ipc_client(state: &mut State, stream: UnixStream) {
    let _span = tracy_client::span!("on_new_ipc_client");
    trace!("new IPC client connected");

    let stream = match state.niri.event_loop.adapt_io(stream) {
        Ok(stream) => stream,
        Err(err) => {
            warn!("error making IPC stream async: {err:?}");
            return;
        }
    };

    let ipc_server = state.niri.ipc_server.as_ref().unwrap();

    let ctx = ClientCtx {
        event_loop: state.niri.event_loop.clone(),
        scheduler: state.niri.scheduler.clone(),
        ipc_outputs: state.backend.ipc_outputs(),
        event_streams: ipc_server.event_streams.clone(),
        event_stream_state: ipc_server.event_stream_state.clone(),
    };

    let future = async move {
        if let Err(err) = handle_client(ctx, stream).await {
            warn!("error handling IPC client: {err:?}");
        }
    };
    if let Err(err) = state.niri.scheduler.schedule(future) {
        warn!("error scheduling IPC stream future: {err:?}");
    }
}

async fn handle_client(ctx: ClientCtx, stream: Async<'static, UnixStream>) -> anyhow::Result<()> {
    let (read, mut write) = stream.split();
    let mut read = BufReader::new(read);

    loop {
        // Don't keep buf around to avoid clients wasting RAM by filling it with bogus data.
        let mut buf = Vec::new();
        let res = read.read_until(b'\n', &mut buf).await;
        match res {
            Ok(0) => return Ok(()),
            Ok(_) => (),
            // Normal client disconnection.
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            Err(err) => {
                return Err(err).context("error reading request");
            }
        }

        let request = serde_json::from_slice(&buf)
            .context("error parsing request")
            .map_err(|err| err.to_string());
        let requested_error = matches!(request, Ok(Request::ReturnError));
        let requested_event_stream = matches!(request, Ok(Request::EventStream));

        let reply = match request {
            Ok(request) => process(&ctx, request).await,
            Err(err) => Err(err),
        };

        if let Err(err) = &reply {
            if !requested_error {
                warn!("error processing IPC request: {err:?}");
            }
        }

        buf.clear();
        serde_json::to_writer(&mut buf, &reply).context("error formatting reply")?;
        buf.push(b'\n');
        write.write_all(&buf).await.context("error writing reply")?;

        if requested_event_stream {
            let (events_tx, events_rx) = async_channel::bounded(EVENT_STREAM_BUFFER_SIZE);
            let (disconnect_tx, disconnect_rx) = async_channel::bounded(1);

            // Spawn a task for the client.
            let client = EventStreamClient {
                events: events_rx,
                disconnect: disconnect_rx,
                write: Box::new(write) as _,
            };
            let future = async move {
                if let Err(err) = handle_event_stream_client(client).await {
                    warn!("error handling IPC event stream client: {err:?}");
                }
            };
            if let Err(err) = ctx.scheduler.schedule(future) {
                warn!("error scheduling IPC event stream future: {err:?}");
            }

            // Send the initial state.
            {
                let state = ctx.event_stream_state.borrow();
                for event in state.replicate() {
                    events_tx
                        .try_send(event)
                        .expect("initial event burst had more events than buffer size");
                }
            }

            // Add it to the list.
            {
                let mut streams = ctx.event_streams.borrow_mut();
                let sender = EventStreamSender {
                    events: events_tx,
                    disconnect: disconnect_tx,
                };
                streams.push(sender);
            }

            return Ok(());
        }
    }
}

async fn process(ctx: &ClientCtx, request: Request) -> Reply {
    let response = match request {
        Request::ReturnError => return Err(String::from("example compositor error")),
        Request::Version => Response::Version(version()),
        Request::Outputs => {
            let ipc_outputs = ctx.ipc_outputs.lock().unwrap().clone();
            let outputs = ipc_outputs.values().cloned().map(|o| (o.name.clone(), o));
            Response::Outputs(outputs.collect())
        }
        Request::Workspaces => {
            let state = ctx.event_stream_state.borrow();
            let workspaces = state.workspaces.workspaces.values().cloned().collect();
            Response::Workspaces(workspaces)
        }
        Request::Windows => {
            let state = ctx.event_stream_state.borrow();
            let windows = state.windows.windows.values().cloned().collect();
            Response::Windows(windows)
        }
        Request::Layers => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let mut layers = Vec::new();
                for output in state.niri.global_space.outputs() {
                    let name = output.name();
                    for surface in layer_map_for_output(output).layers() {
                        let layer = match surface.layer() {
                            Layer::Background => niri_ipc::Layer::Background,
                            Layer::Bottom => niri_ipc::Layer::Bottom,
                            Layer::Top => niri_ipc::Layer::Top,
                            Layer::Overlay => niri_ipc::Layer::Overlay,
                        };
                        let keyboard_interactivity =
                            match surface.cached_state().keyboard_interactivity {
                                KeyboardInteractivity::None => {
                                    niri_ipc::LayerSurfaceKeyboardInteractivity::None
                                }
                                KeyboardInteractivity::Exclusive => {
                                    niri_ipc::LayerSurfaceKeyboardInteractivity::Exclusive
                                }
                                KeyboardInteractivity::OnDemand => {
                                    niri_ipc::LayerSurfaceKeyboardInteractivity::OnDemand
                                }
                            };

                        layers.push(niri_ipc::LayerSurface {
                            namespace: surface.namespace().to_owned(),
                            output: name.clone(),
                            layer,
                            keyboard_interactivity,
                        });
                    }
                }

                let _ = tx.send_blocking(layers);
            });
            let result = rx.recv().await;
            let layers = result.map_err(|_| String::from("error getting layers info"))?;
            Response::Layers(layers)
        }
        Request::KeyboardLayouts => {
            let state = ctx.event_stream_state.borrow();
            let layout = state.keyboard_layouts.keyboard_layouts.clone();
            let layout = layout.expect("keyboard layouts should be set at startup");
            Response::KeyboardLayouts(layout)
        }
        Request::FocusedWindow => {
            let state = ctx.event_stream_state.borrow();
            let windows = &state.windows.windows;
            let window = windows.values().find(|win| win.is_focused).cloned();
            Response::FocusedWindow(window)
        }
        Request::PickWindow => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let pointer = state.niri.seat.get_pointer().unwrap();
                let start_data = PointerGrabStartData {
                    focus: None,
                    button: 0,
                    location: pointer.current_location(),
                };
                let grab = PickWindowGrab::new(start_data);
                // The `WindowPickGrab` ungrab handler will cancel the previous ongoing pick, if
                // any.
                pointer.set_grab(state, grab, SERIAL_COUNTER.next_serial(), Focus::Clear);
                state.niri.pick_window = Some(tx);
                state
                    .niri
                    .cursor_manager
                    .set_cursor_image(CursorImageStatus::Named(CursorIcon::Crosshair));
                // Redraw to update the cursor.
                state.niri.queue_redraw_all();
            });
            let result = rx.recv().await;
            let id = result.map_err(|_| String::from("error getting picked window info"))?;
            let window = id.and_then(|id| {
                let state = ctx.event_stream_state.borrow();
                state.windows.windows.get(&id.get()).cloned()
            });
            Response::PickedWindow(window)
        }
        Request::PickColor => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                state.handle_pick_color(tx);
            });
            let result = rx.recv().await;
            let color = result.map_err(|_| String::from("error getting picked color"))?;
            Response::PickedColor(color)
        }
        Request::Action(action) => {
            validate_action(&action)?;

            let (tx, rx) = async_channel::bounded(1);

            let action = niri_config::Action::from(action);
            ctx.event_loop.insert_idle(move |state| {
                // Make sure some logic like workspace clean-up has a chance to run before doing
                // actions.
                state.niri.advance_animations();
                // This action didn't come from an input, so just use the current time.
                let time = InputTime::now();
                state.do_action(action, false, time);
                let _ = tx.send_blocking(());
            });

            // Wait until the action has been processed before returning. This is important for a
            // few actions, for instance for DoScreenTransition this wait ensures that the screen
            // contents were sampled into the texture.
            let _ = rx.recv().await;
            Response::Handled
        }
        Request::Output { output, action } => {
            action.validate()?;

            let ipc_outputs = ctx.ipc_outputs.lock().unwrap();
            let found = ipc_outputs
                .values()
                .any(|o| OutputName::from_ipc_output(o).matches(&output));
            let response = if found {
                OutputConfigChanged::Applied
            } else {
                OutputConfigChanged::OutputWasMissing
            };
            drop(ipc_outputs);

            ctx.event_loop.insert_idle(move |state| {
                state.apply_transient_output_config(&output, action);
            });

            Response::OutputConfigChanged(response)
        }
        Request::FocusedOutput => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let active_output = state
                    .niri
                    .layout
                    .active_output()
                    .map(|output| output.name());

                let output = active_output.and_then(|active_output| {
                    state
                        .backend
                        .ipc_outputs()
                        .lock()
                        .unwrap()
                        .values()
                        .find(|o| o.name == active_output)
                        .cloned()
                });

                let _ = tx.send_blocking(output);
            });
            let result = rx.recv().await;
            let output = result.map_err(|_| String::from("error getting active output info"))?;
            Response::FocusedOutput(output)
        }
        Request::EventStream => Response::Handled,
        Request::OverviewState => {
            let state = ctx.event_stream_state.borrow();
            let is_open = state.overview.is_open;
            Response::OverviewState(Overview { is_open })
        }
        Request::Casts => {
            let state = ctx.event_stream_state.borrow();
            let casts = state.casts.casts.values().cloned().collect();
            Response::Casts(casts)
        }
        Request::RoadbedInfo => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let locked = state.niri.is_locked();
                let trust_active = state.niri.roadbed.trust.is_active();
                let (cursor_x, cursor_y) = if locked || trust_active {
                    (0.0, 0.0)
                } else {
                    let loc = state.niri.seat.get_pointer().unwrap().current_location();
                    (loc.x, loc.y)
                };
                let info = niri_ipc::roadbed::RoadbedInfo {
                    version: version(),
                    base_niri: String::from("26.12"),
                    shell_socket: state
                        .niri
                        .roadbed
                        .shell_socket_path()
                        .map(|p| p.display().to_string()),
                    siding_workspace: state.niri.roadbed.siding.workspace_name.clone(),
                    active_profile: state.niri.roadbed.tracks.profile().to_owned(),
                    active_drawer: state
                        .niri
                        .roadbed
                        .drawers
                        .active_drawer()
                        .map(str::to_owned),
                    trust_active,
                    blocked_focus_steals: state.niri.roadbed.siding.blocked_steals(),
                    locked,
                    honors_activation: true,
                    cursor_x,
                    cursor_y,
                };
                let _ = tx.send_blocking(info);
            });
            let info = rx
                .recv()
                .await
                .map_err(|_| String::from("error reading Roadbed info"))?;
            Response::RoadbedInfo(info)
        }
        Request::RoadbedSidingSpawn {
            label,
            target_hz,
            muted,
            ttl_secs,
        } => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let tok = state
                    .niri
                    .roadbed
                    .siding
                    .issue_token(label, target_hz, muted, ttl_secs);
                let _ = tx.send_blocking(niri_ipc::roadbed::RoadbedSidingToken {
                    value: tok.value,
                    label: tok.label,
                    target_hz: tok.target_hz,
                    muted: tok.muted,
                    expires_unix_secs: tok.expires_unix_secs,
                });
            });
            let tok = rx
                .recv()
                .await
                .map_err(|_| String::from("error issuing Siding token"))?;
            Response::RoadbedSidingToken(tok)
        }
        Request::RoadbedSidingList => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let wins = state
                    .niri
                    .roadbed
                    .siding
                    .windows()
                    .into_iter()
                    .map(|w| niri_ipc::roadbed::RoadbedSidingWindow {
                        window_id: w.window_id,
                        label: w.label,
                        app_id: w.app_id,
                        title: w.title,
                        real_pid: w.real_pid,
                        target_hz: w.target_hz,
                        muted: w.muted,
                        frame_seq: w.frame_seq,
                    })
                    .collect();
                let _ = tx.send_blocking(wins);
            });
            let wins = rx
                .recv()
                .await
                .map_err(|_| String::from("error listing Siding windows"))?;
            Response::RoadbedSidingWindows(wins)
        }
        Request::RoadbedDrawerStatus => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let rect = state.niri.roadbed.drawers.active_rect();
                let status = niri_ipc::roadbed::RoadbedDrawerStatus {
                    active_drawer: state
                        .niri
                        .roadbed
                        .drawers
                        .active_drawer()
                        .map(str::to_owned),
                    x: rect.map(|r| r.x),
                    y: rect.map(|r| r.y),
                    width: rect.map(|r| r.width),
                    height: rect.map(|r| r.height),
                };
                let _ = tx.send_blocking(status);
            });
            let status = rx
                .recv()
                .await
                .map_err(|_| String::from("error reading drawer status"))?;
            Response::RoadbedDrawerStatus(status)
        }
        Request::RoadbedWindowRects => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let rects = state
                    .niri
                    .roadbed_window_rects()
                    .into_iter()
                    .map(|r| niri_ipc::roadbed::RoadbedWindowRect {
                        window_id: r.window_id,
                        app_id: r.app_id,
                        title: r.title,
                        output: r.output,
                        x: r.x,
                        y: r.y,
                        width: r.width,
                        height: r.height,
                        floating: r.floating,
                        redaction: match r.redaction {
                            roadbed_trust::RedactionMode::None => String::from("none"),
                            roadbed_trust::RedactionMode::SolidNord => String::from("solid_nord"),
                            roadbed_trust::RedactionMode::HeavyBlur => String::from("heavy_blur"),
                            roadbed_trust::RedactionMode::Omit => String::from("omit"),
                        },
                    })
                    .collect();
                let _ = tx.send_blocking(rects);
            });
            let rects = rx
                .recv()
                .await
                .map_err(|_| String::from("error reading window rects"))?;
            Response::RoadbedWindowRects(rects)
        }
        Request::RoadbedLayers => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let mut layers = Vec::new();
                for output in state.niri.global_space.outputs() {
                    let Some(output_geo) = state.niri.global_space.output_geometry(output) else {
                        continue;
                    };
                    let name = output.name();
                    let layer_map = layer_map_for_output(output);
                    for surface in layer_map.layers() {
                        let Some(layer_geo) = layer_map.layer_geometry(surface) else {
                            continue;
                        };
                        let layer = match surface.layer() {
                            Layer::Background => String::from("background"),
                            Layer::Bottom => String::from("bottom"),
                            Layer::Top => String::from("top"),
                            Layer::Overlay => String::from("overlay"),
                        };
                        let pid = get_credentials_for_surface(surface.wl_surface()).map(|c| c.pid);
                        layers.push(niri_ipc::roadbed::RoadbedLayerSurface {
                            namespace: surface.namespace().to_owned(),
                            output: name.clone(),
                            layer,
                            x: f64::from(output_geo.loc.x) + f64::from(layer_geo.loc.x),
                            y: f64::from(output_geo.loc.y) + f64::from(layer_geo.loc.y),
                            width: f64::from(layer_geo.size.w),
                            height: f64::from(layer_geo.size.h),
                            pid,
                        });
                    }
                }
                let _ = tx.send_blocking(layers);
            });
            let layers = rx
                .recv()
                .await
                .map_err(|_| String::from("error reading Roadbed layers"))?;
            Response::RoadbedLayers(layers)
        }
        Request::RoadbedTrustStatus => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let active = state.niri.roadbed.trust.active_session();
                let status = niri_ipc::roadbed::RoadbedTrustStatus {
                    active: active.is_some(),
                    client_bin: active.map(|s| s.client_bin.clone()),
                    blocked_synthetic_inputs: state.niri.roadbed.trust.blocked_synthetic_inputs(),
                };
                let _ = tx.send_blocking(status);
            });
            let status = rx
                .recv()
                .await
                .map_err(|_| String::from("error reading trust status"))?;
            Response::RoadbedTrustStatus(status)
        }
        Request::RoadbedPrivacyStatus => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let status = niri_ipc::roadbed::RoadbedPrivacyStatus {
                    enabled: state.niri.roadbed.privacy.enabled,
                    default_mode: match state.niri.roadbed.privacy.default_mode {
                        roadbed_trust::RedactionMode::None => String::from("none"),
                        roadbed_trust::RedactionMode::SolidNord => String::from("solid_nord"),
                        roadbed_trust::RedactionMode::HeavyBlur => String::from("heavy_blur"),
                        roadbed_trust::RedactionMode::Omit => String::from("omit"),
                    },
                    redact_app_ids: state.niri.roadbed.privacy.redact_app_ids(),
                    active_screencasts: state.niri.roadbed.privacy.active_screencasts(),
                };
                let _ = tx.send_blocking(status);
            });
            let status = rx
                .recv()
                .await
                .map_err(|_| String::from("error reading privacy status"))?;
            Response::RoadbedPrivacyStatus(status)
        }
        Request::RoadbedOledStatus => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let outputs: Vec<String> = state
                    .niri
                    .global_space
                    .outputs()
                    .map(|o| o.name())
                    .collect();
                let statuses = state
                    .niri
                    .roadbed
                    .oled
                    .statuses(&outputs)
                    .into_iter()
                    .map(|s| niri_ipc::roadbed::RoadbedOledOutput {
                        output_name: s.output_name,
                        shift_x: s.shift_x,
                        shift_y: s.shift_y,
                        blanked: s.blanked,
                        static_dwell_secs: s.static_dwell_secs,
                        peak_zone_label: s.peak_zone_label,
                    })
                    .collect();
                let _ = tx.send_blocking(statuses);
            });
            let statuses = rx
                .recv()
                .await
                .map_err(|_| String::from("error reading OLED status"))?;
            Response::RoadbedOledStatus(statuses)
        }
        Request::RoadbedOledBlank { output, blanked } => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                state
                    .niri
                    .roadbed
                    .oled
                    .set_blank(output.as_deref(), blanked);
                state.niri.queue_redraw_all();
                let _ = tx.send_blocking(());
            });
            rx.recv()
                .await
                .map_err(|_| String::from("error toggling OLED blank state"))?;
            Response::Handled
        }
        Request::RoadbedIdleInhibitors => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                state.niri.refresh_idle_inhibit();
                let list = state
                    .niri
                    .roadbed
                    .oled
                    .inhibitors()
                    .iter()
                    .map(|i| niri_ipc::roadbed::RoadbedIdleInhibitor {
                        app_id: i.app_id.clone(),
                        title: i.title.clone(),
                        pid: i.pid,
                        output_name: i.output_name.clone(),
                    })
                    .collect();
                let _ = tx.send_blocking(list);
            });
            let list = rx
                .recv()
                .await
                .map_err(|_| String::from("error reading idle inhibitors"))?;
            Response::RoadbedIdleInhibitors(list)
        }
        Request::RoadbedPbpState => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let pbp = &state.niri.roadbed.pbp;
                let _ = tx.send_blocking(niri_ipc::roadbed::RoadbedPbpState {
                    mode: pbp.mode.as_str().to_owned(),
                    primary_output: pbp.primary_output.clone(),
                    secondary_output: pbp.secondary_output.clone(),
                    physical_width_mm: pbp.physical_width_mm,
                    physical_height_mm: pbp.physical_height_mm,
                });
            });
            let st = rx
                .recv()
                .await
                .map_err(|_| String::from("error reading PBP state"))?;
            Response::RoadbedPbpState(st)
        }
        Request::RoadbedPbpSetMode { mode } => {
            match roadbed_pbp::TopologyMode::parse_strict(&mode) {
                Some(roadbed_pbp::TopologyMode::Dual) => {}
                Some(_) => {
                    return Err(String::from(
                        "PBP virtual spanning modes are not implemented in v0.1.0; only dual mode is supported",
                    ));
                }
                None => {
                    return Err(format!("unknown PBP topology mode '{mode}'"));
                }
            }
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                state
                    .niri
                    .roadbed
                    .pbp
                    .set_mode(roadbed_pbp::TopologyMode::Dual);
                let pbp = &state.niri.roadbed.pbp;
                let _ = tx.send_blocking(niri_ipc::roadbed::RoadbedPbpState {
                    mode: pbp.mode.as_str().to_owned(),
                    primary_output: pbp.primary_output.clone(),
                    secondary_output: pbp.secondary_output.clone(),
                    physical_width_mm: pbp.physical_width_mm,
                    physical_height_mm: pbp.physical_height_mm,
                });
            });
            let st = rx
                .recv()
                .await
                .map_err(|_| String::from("error setting PBP mode"))?;
            Response::RoadbedPbpState(st)
        }
        Request::RoadbedTracks => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let tracks = state
                    .niri
                    .roadbed
                    .tracks
                    .tracks()
                    .into_iter()
                    .map(|t| niri_ipc::roadbed::RoadbedTrack {
                        id: t.id,
                        name: t.name,
                        project: t.project,
                        repo_path: t.repo_path,
                        workspace_ids: t.workspace_ids,
                        lamp: t.lamp.as_str().to_owned(),
                        active: t.active,
                    })
                    .collect();
                let _ = tx.send_blocking(tracks);
            });
            let tracks = rx
                .recv()
                .await
                .map_err(|_| String::from("error listing tracks"))?;
            Response::RoadbedTracks(tracks)
        }
        Request::RoadbedProfile { profile } => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let res = state.niri.roadbed.tracks.set_profile(&profile);
                let _ = tx.send_blocking(res);
            });
            let res = rx
                .recv()
                .await
                .map_err(|_| String::from("error setting session profile"))??;
            Response::RoadbedProfile(res)
        }
        Request::RoadbedFxStatus => {
            let (tx, rx) = async_channel::bounded(1);
            ctx.event_loop.insert_idle(move |state| {
                let fx = &state.niri.roadbed.fx;
                let _ = tx.send_blocking(niri_ipc::roadbed::RoadbedFxStatus {
                    enabled: false,
                    animation_node_count: roadbed_fx::AnimNode::CHILD_COUNT,
                    rounding_power: fx.rounding_power,
                    ignore_alpha: fx.ignore_alpha,
                    shadow_ignore_window: fx.shadow_ignore_window,
                    border_angle_deg_per_sec: fx.border_angle_deg_per_sec,
                    no_anim_namespaces: fx.tree.no_anim_namespaces(),
                    active_exit_snapshots: fx.active_exit_snapshots().len(),
                });
            });
            let st = rx
                .recv()
                .await
                .map_err(|_| String::from("error reading roadbed-fx status"))?;
            Response::RoadbedFxStatus(st)
        }
    };

    Ok(response)
}

fn validate_action(action: &Action) -> Result<(), String> {
    if let Action::Screenshot { path, .. }
    | Action::ScreenshotScreen { path, .. }
    | Action::ScreenshotWindow { path, .. }
    | Action::LoadConfigFile { path } = action
    {
        if let Some(path) = path {
            // Relative paths are resolved against the niri compositor's working directory, which
            // is almost certainly not what you want.
            if !Path::new(path).is_absolute() {
                return Err(format!("path must be absolute: {path}"));
            }
        }
    }

    if let Action::LoadConfigFile { path: Some(path) } = action {
        let p = Path::new(path);
        if !p.is_file() {
            return Err(format!("path does not point to a file: {path}"));
        }
    }

    Ok(())
}

async fn handle_event_stream_client(client: EventStreamClient) -> anyhow::Result<()> {
    let EventStreamClient {
        events,
        disconnect,
        mut write,
    } = client;

    while let Ok(event) = events.recv().await {
        let mut buf = serde_json::to_vec(&event).context("error formatting event")?;
        buf.push(b'\n');

        let res = select_biased! {
            _ = disconnect.recv().fuse() => return Ok(()),
            res = write.write_all(&buf).fuse() => res,
        };

        match res {
            Ok(()) => (),
            // Normal client disconnection.
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            res @ Err(_) => res.context("error writing event")?,
        }
    }

    Ok(())
}

fn make_ipc_window(
    mapped: &Mapped,
    workspace_id: Option<WorkspaceId>,
    layout: WindowLayout,
) -> niri_ipc::Window {
    with_toplevel_role(mapped.toplevel(), |role| niri_ipc::Window {
        id: mapped.id().get(),
        title: role.title.clone(),
        app_id: role.app_id.clone(),
        pid: mapped.credentials().map(|c| c.pid),
        workspace_id: workspace_id.map(|id| id.get()),
        is_focused: mapped.is_focused(),
        is_floating: mapped.is_floating(),
        is_urgent: mapped.is_urgent(),
        layout,
        focus_timestamp: mapped.get_focus_timestamp().map(Timestamp::from),
    })
}

impl State {
    pub fn ipc_keyboard_layouts_changed(&mut self) {
        let keyboard = self.niri.seat.get_keyboard().unwrap();
        let keyboard_layouts = keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().unwrap();
            let layouts = xkb.layouts();
            KeyboardLayouts {
                names: layouts
                    .map(|layout| xkb.layout_name(layout).to_owned())
                    .collect(),
                current_idx: xkb.active_layout().0 as u8,
            }
        });

        let Some(server) = &self.niri.ipc_server else {
            return;
        };

        let mut state = server.event_stream_state.borrow_mut();
        let state = &mut state.keyboard_layouts;

        let event = Event::KeyboardLayoutsChanged { keyboard_layouts };
        state.apply(event.clone());
        server.send_event(event);
    }

    pub fn ipc_refresh_keyboard_layout_index(&mut self) {
        let keyboard = self.niri.seat.get_keyboard().unwrap();
        let idx = keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().unwrap();
            xkb.active_layout().0 as u8
        });

        let Some(server) = &self.niri.ipc_server else {
            return;
        };

        let mut state = server.event_stream_state.borrow_mut();
        let state = &mut state.keyboard_layouts;

        if state.keyboard_layouts.as_ref().unwrap().current_idx == idx {
            return;
        }

        let event = Event::KeyboardLayoutSwitched { idx };
        state.apply(event.clone());
        server.send_event(event);
    }

    pub fn ipc_refresh_layout(&mut self) {
        self.ipc_refresh_workspaces();
        self.ipc_refresh_windows();
        self.ipc_refresh_overview();
    }

    fn ipc_refresh_workspaces(&mut self) {
        let Some(server) = &self.niri.ipc_server else {
            return;
        };

        let _span = tracy_client::span!("State::ipc_refresh_workspaces");

        let mut state = server.event_stream_state.borrow_mut();
        let state = &mut state.workspaces;

        let mut events = Vec::new();
        let layout = &self.niri.layout;
        let focused_ws_id = layout.active_workspace().map(|ws| ws.id().get());

        // Check for workspace changes.
        let mut seen = HashSet::new();
        let mut need_workspaces_changed = false;
        for (mon, ws_idx, ws) in layout.workspaces() {
            let id = ws.id().get();
            seen.insert(id);

            let Some(ipc_ws) = state.workspaces.get(&id) else {
                // A new workspace was added.
                need_workspaces_changed = true;
                break;
            };

            // Check for any changes that we can't signal as individual events.
            let output_name = mon.map(|mon| mon.output_name());
            if ipc_ws.idx != u8::try_from(ws_idx + 1).unwrap_or(u8::MAX)
                || ipc_ws.name.as_ref() != ws.name()
                || ipc_ws.output.as_ref() != output_name
            {
                need_workspaces_changed = true;
                break;
            }

            let active_window_id = ws.active_window().map(|win| win.id().get());
            if ipc_ws.active_window_id != active_window_id {
                events.push(Event::WorkspaceActiveWindowChanged {
                    workspace_id: id,
                    active_window_id,
                });
            }

            // Check if this workspace urgent state changed.
            let urgent = ws.is_urgent();
            if urgent != ipc_ws.is_urgent {
                events.push(Event::WorkspaceUrgencyChanged { id, urgent });
            }

            // Check if this workspace became focused.
            let is_focused = Some(id) == focused_ws_id;
            if is_focused && !ipc_ws.is_focused {
                events.push(Event::WorkspaceActivated { id, focused: true });
                continue;
            }

            // Check if this workspace became active.
            let is_active = mon.is_some_and(|mon| mon.active_workspace_idx() == ws_idx);
            if is_active && !ipc_ws.is_active {
                events.push(Event::WorkspaceActivated { id, focused: false });
            }
        }

        // Check if any workspaces were removed.
        if !need_workspaces_changed && state.workspaces.keys().any(|id| !seen.contains(id)) {
            need_workspaces_changed = true;
        }

        if need_workspaces_changed {
            events.clear();

            let workspaces = layout
                .workspaces()
                .map(|(mon, ws_idx, ws)| {
                    let id = ws.id().get();
                    Workspace {
                        id,
                        idx: u8::try_from(ws_idx + 1).unwrap_or(u8::MAX),
                        name: ws.name().cloned(),
                        output: mon.map(|mon| mon.output_name().clone()),
                        is_urgent: ws.is_urgent(),
                        is_active: mon.is_some_and(|mon| mon.active_workspace_idx() == ws_idx),
                        is_focused: Some(id) == focused_ws_id,
                        active_window_id: ws.active_window().map(|win| win.id().get()),
                    }
                })
                .collect();

            events.push(Event::WorkspacesChanged { workspaces });
        }

        for event in events {
            state.apply(event.clone());
            server.send_event(event);
        }
    }

    fn ipc_refresh_windows(&mut self) {
        let Some(server) = &self.niri.ipc_server else {
            return;
        };

        let _span = tracy_client::span!("State::ipc_refresh_windows");

        let mut state = server.event_stream_state.borrow_mut();
        let state = &mut state.windows;

        let mut events = Vec::new();
        let layout = &self.niri.layout;

        let mut batch_change_layouts: Vec<(u64, WindowLayout)> = Vec::new();

        // Check for window changes.
        let mut seen = HashSet::new();
        let mut focused_id = None;
        layout.with_windows(|mapped, _, ws_id, window_layout| {
            let id = mapped.id().get();
            seen.insert(id);

            if mapped.is_focused() {
                focused_id = Some(id);
            }

            let Some(ipc_win) = state.windows.get(&id) else {
                let window = make_ipc_window(mapped, ws_id, window_layout);
                events.push(Event::WindowOpenedOrChanged { window });
                return;
            };

            let workspace_id = ws_id.map(|id| id.get());
            let mut changed =
                ipc_win.workspace_id != workspace_id || ipc_win.is_floating != mapped.is_floating();

            changed |= with_toplevel_role(mapped.toplevel(), |role| {
                ipc_win.title != role.title || ipc_win.app_id != role.app_id
            });

            if changed {
                let window = make_ipc_window(mapped, ws_id, window_layout);
                events.push(Event::WindowOpenedOrChanged { window });
                return;
            }

            if ipc_win.layout != window_layout {
                batch_change_layouts.push((id, window_layout));
            }

            if mapped.is_focused() && !ipc_win.is_focused {
                events.push(Event::WindowFocusChanged { id: Some(id) });
            }

            let focus_timestamp = mapped.get_focus_timestamp().map(Timestamp::from);
            if focus_timestamp != ipc_win.focus_timestamp {
                events.push(Event::WindowFocusTimestampChanged {
                    id,
                    focus_timestamp,
                });
            }

            let urgent = mapped.is_urgent();
            if urgent != ipc_win.is_urgent {
                events.push(Event::WindowUrgencyChanged { id, urgent })
            }
        });

        // It might make sense to push layout changes after closed windows (since windows about to
        // be closed will occupy the same column/tile positions as the window that moved into this
        // vacated space), but also we are already pushing some layout changes in
        // WindowOpenedOrChanged above, meaning that the receiving end has to handle this case
        // anyway.
        if !batch_change_layouts.is_empty() {
            events.push(Event::WindowLayoutsChanged {
                changes: batch_change_layouts,
            });
        }

        // Check for closed windows.
        let mut ipc_focused_id = None;
        for (id, ipc_win) in &state.windows {
            if !seen.contains(id) {
                events.push(Event::WindowClosed { id: *id });
            }

            if ipc_win.is_focused {
                ipc_focused_id = Some(id);
            }
        }

        // Extra check for focus becoming None, since the checks above only work for focus becoming
        // a different window.
        if focused_id.is_none() && ipc_focused_id.is_some() {
            events.push(Event::WindowFocusChanged { id: None });
        }

        for event in events {
            state.apply(event.clone());
            server.send_event(event);
        }
    }

    pub fn ipc_refresh_overview(&mut self) {
        let Some(server) = &self.niri.ipc_server else {
            return;
        };

        let mut state = server.event_stream_state.borrow_mut();
        let state = &mut state.overview;
        let is_open = self.niri.layout.is_overview_open();

        if state.is_open == is_open {
            return;
        }

        let event = Event::OverviewOpenedOrClosed { is_open };
        state.apply(event.clone());
        server.send_event(event);
    }

    pub fn ipc_refresh_casts(&mut self) {
        let Some(server) = &self.niri.ipc_server else {
            return;
        };

        let _span = tracy_client::span!("State::ipc_refresh_casts");

        let mut state = server.event_stream_state.borrow_mut();
        let state = &mut state.casts;

        let mut events = Vec::new();
        let mut seen = HashSet::new();

        // Check PipeWire screencasts.
        #[cfg(feature = "xdp-gnome-screencast")]
        {
            // Check pending dynamic casts.
            for pending in &self.niri.casting.pending_dynamic_casts {
                let stream_id = pending.stream_id.get();
                seen.insert(stream_id);

                // Pending dynamic casts don't change any properties, so we only need to check if
                // it's missing from the state.
                if !state.casts.contains_key(&stream_id) {
                    let cast = niri_ipc::Cast {
                        session_id: pending.session_id.get(),
                        stream_id,
                        kind: niri_ipc::CastKind::PipeWire,
                        target: niri_ipc::CastTarget::Nothing {},
                        is_dynamic_target: true,
                        is_active: false,
                        pid: None,
                        pw_node_id: None,
                    };
                    events.push(Event::CastStartedOrChanged { cast });
                }
            }

            // Check active casts.
            for cast in &self.niri.casting.casts {
                let stream_id = cast.stream_id.get();
                seen.insert(stream_id);

                let pw_node_id = cast.node_id();
                if state.casts.get(&stream_id).is_none_or(|existing| {
                    // Only these properties can change.
                    existing.is_active != cast.is_active()
                        || !cast.target.matches(&existing.target)
                        || existing.pw_node_id != pw_node_id
                }) {
                    let cast = niri_ipc::Cast {
                        session_id: cast.session_id.get(),
                        stream_id,
                        kind: niri_ipc::CastKind::PipeWire,
                        target: cast.target.make_ipc(),
                        is_dynamic_target: cast.dynamic_target,
                        is_active: cast.is_active(),
                        pid: None,
                        pw_node_id,
                    };
                    events.push(Event::CastStartedOrChanged { cast });
                }
            }
        }

        // Check screencopy casts.
        //
        // First, clear expired casts. Ideally we'd have a deadline timer, but our 1 second frame
        // callback timer calls refresh regularly, so that's fine as is.
        self.niri.screencopy_state.clear_expired_casts();

        for queue in self.niri.screencopy_state.queues() {
            if let Some(cast_info) = queue.cast() {
                let stream_id = cast_info.stream_id.get();
                seen.insert(stream_id);

                if state.casts.get(&stream_id).is_none_or(|existing| {
                    // Only this property can change.
                    match &existing.target {
                        niri_ipc::CastTarget::Output { name } => *name != cast_info.output_name,
                        _ => true,
                    }
                }) {
                    let cast = niri_ipc::Cast {
                        session_id: cast_info.session_id.get(),
                        stream_id,
                        kind: niri_ipc::CastKind::WlrScreencopy,
                        target: niri_ipc::CastTarget::Output {
                            name: cast_info.output_name.clone(),
                        },
                        is_dynamic_target: false,
                        is_active: true,
                        pid: queue.credentials().map(|creds| creds.pid),
                        pw_node_id: None,
                    };
                    events.push(Event::CastStartedOrChanged { cast });
                }
            }
        }

        // Check ext-image-copy-capture casts.
        //
        // Unlike wlr-screencopy, a session is an explicit protocol object, so
        // the cast lifetime is tied to it. Dead sessions are already dropped by
        // refresh_image_copy_capture(), which runs before this. Sessions which
        // have requested only one frame are screenshots, not casts.
        let output_sessions = self
            .niri
            .image_copy_sessions
            .iter()
            .filter(|s| s.is_cast())
            .map(|s| {
                (
                    niri_ipc::CastKind::ExtImageCopyCapture,
                    s.session_id,
                    s.stream_id,
                    s.session.source(),
                    s.credentials,
                )
            });
        let cursor_sessions = self
            .niri
            .image_copy_cursor_sessions
            .iter()
            .filter(|s| s.is_cast())
            .map(|s| {
                (
                    niri_ipc::CastKind::ExtImageCopyCaptureCursor,
                    s.session_id,
                    s.stream_id,
                    s.session.source(),
                    s.credentials,
                )
            });
        for (kind, session_id, stream_id, source, credentials) in
            output_sessions.chain(cursor_sessions)
        {
            let target = if let Some(output) = source_output(&source) {
                niri_ipc::CastTarget::Output {
                    name: output.name(),
                }
            } else if let Some(id) = source_mapped_id(&source) {
                niri_ipc::CastTarget::Window { id: id.get() }
            } else {
                niri_ipc::CastTarget::Nothing {}
            };

            let stream_id = stream_id.get();
            seen.insert(stream_id);

            if !state.casts.contains_key(&stream_id) {
                let cast = niri_ipc::Cast {
                    session_id: session_id.get(),
                    stream_id,
                    kind,
                    target,
                    is_dynamic_target: false,
                    is_active: true,
                    pid: credentials.map(|creds| creds.pid),
                    pw_node_id: None,
                };
                events.push(Event::CastStartedOrChanged { cast });
            }
        }

        // Check for stopped casts.
        for stream_id in state.casts.keys() {
            if !seen.contains(stream_id) {
                events.push(Event::CastStopped {
                    stream_id: *stream_id,
                });
            }
        }

        for event in events {
            state.apply(event.clone());
            server.send_event(event);
        }
    }

    pub fn ipc_refresh_touchpad(&mut self) {
        let Some(server) = &self.niri.ipc_server else {
            return;
        };

        let mut state = server.event_stream_state.borrow_mut();
        let state = &mut state.touchpad;
        let on = !self.niri.touchpad_disabled_by_toggle;

        if state.on == on {
            return;
        }

        let event = Event::TouchpadToggled { on };
        state.apply(event.clone());
        server.send_event(event);
    }

    pub fn ipc_config_loaded(&mut self, failed: bool) {
        let Some(server) = &self.niri.ipc_server else {
            return;
        };
        let mut state = server.event_stream_state.borrow_mut();

        let event = Event::ConfigLoaded { failed };
        state.apply(event.clone());
        server.send_event(event);
    }

    pub fn ipc_screenshot_taken(&mut self, path: Option<String>) {
        let Some(server) = &self.niri.ipc_server else {
            return;
        };
        let mut state = server.event_stream_state.borrow_mut();

        let event = Event::ScreenshotCaptured { path };
        state.apply(event.clone());
        server.send_event(event);
    }

    pub fn ipc_roadbed_pointer_press(&self, x: f64, y: f64, button: u32) {
        if self.niri.is_locked() || self.niri.roadbed.trust.is_active() {
            return;
        }
        let Some(server) = &self.niri.ipc_server else {
            return;
        };
        server.send_event(Event::RoadbedPointerPress { x, y, button });
    }

    #[cfg(test)]
    pub fn connect_test_ipc_client(&mut self, stream: UnixStream) {
        on_new_ipc_client(self, stream);
    }
}
