use std::fs;
use std::os::fd::AsFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use roadbed_proto::client::tracks::zlr_tracks_manager_v1::{self, ZlrTracksManagerV1};
use roadbed_proto::security::{
    bind_privileged_socket, current_euid, PeerCredentials, PrivilegedClientGate,
};
use roadbed_proto::server::attention::zlr_attention_manager_v1::ZlrAttentionManagerV1;
use roadbed_proto::server::drawer::zlr_drawer_manager_v1::ZlrDrawerManagerV1;
use roadbed_proto::server::panel_care::zlr_panel_care_v1::ZlrPanelCareV1;
use roadbed_proto::server::pbp::zlr_pbp_manager_v1::ZlrPbpManagerV1;
use roadbed_proto::server::privacy::zlr_privacy_manager_v1::ZlrPrivacyManagerV1;
use roadbed_proto::server::siding::zlr_siding_manager_v1::ZlrSidingManagerV1;
use roadbed_proto::server::tracks::zlr_tracks_manager_v1 as srv_tracks;
use roadbed_proto::PRIVILEGED_GLOBALS;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use wayland_server::{Client, DataInit, Dispatch as SrvDispatch, Display, GlobalDispatch, New};

fn temp_socket_path(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "roadbed-proto-{label}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir.join("sock")
}

struct TestClientData {
    via_shell_socket: bool,
    peer_uid: u32,
    has_security_context: bool,
}

impl ClientData for TestClientData {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

struct ServerState {
    gate: PrivilegedClientGate,
    saw_profile: Arc<Mutex<Option<String>>>,
}

fn can_view_privileged(data: &TestClientData, gate: PrivilegedClientGate) -> bool {
    gate.allows(
        data.via_shell_socket,
        data.peer_uid,
        data.has_security_context,
    )
}

macro_rules! noop_global {
    ($iface:ty) => {
        impl GlobalDispatch<$iface, ()> for ServerState {
            fn bind(
                _: &mut Self,
                _: &wayland_server::DisplayHandle,
                _: &Client,
                _: New<$iface>,
                _: &(),
                _: &mut DataInit<'_, Self>,
            ) {
                unreachable!("only tracks is bound in this test")
            }

            fn can_view(client: Client, _: &()) -> bool {
                let Some(data) = client.get_data::<TestClientData>() else {
                    return false;
                };
                can_view_privileged(data, PrivilegedClientGate::for_current_uid())
            }
        }
    };
}

noop_global!(ZlrDrawerManagerV1);
noop_global!(ZlrSidingManagerV1);
noop_global!(ZlrAttentionManagerV1);
noop_global!(ZlrPrivacyManagerV1);
noop_global!(ZlrPanelCareV1);
noop_global!(ZlrPbpManagerV1);

impl GlobalDispatch<srv_tracks::ZlrTracksManagerV1, ()> for ServerState {
    fn bind(
        _: &mut Self,
        _: &wayland_server::DisplayHandle,
        _: &Client,
        resource: New<srv_tracks::ZlrTracksManagerV1>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, _: &()) -> bool {
        let Some(data) = client.get_data::<TestClientData>() else {
            return false;
        };
        can_view_privileged(data, PrivilegedClientGate::for_current_uid())
    }
}

impl SrvDispatch<srv_tracks::ZlrTracksManagerV1, ()> for ServerState {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &srv_tracks::ZlrTracksManagerV1,
        request: srv_tracks::Request,
        _data: &(),
        _dhandle: &wayland_server::DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if let srv_tracks::Request::SetProfile { profile } = request {
            *state.saw_profile.lock().unwrap() = Some(profile.clone());
            resource.profile_changed(profile);
        }
    }
}

#[derive(Default)]
struct ClientState {
    globals: Vec<(u32, String, u32)>,
    profile_changed: Option<String>,
}

impl Dispatch<WlRegistry, ()> for ClientState {
    fn event(
        state: &mut Self,
        _proxy: &WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            state.globals.push((name, interface, version));
        }
    }
}

impl Dispatch<ZlrTracksManagerV1, ()> for ClientState {
    fn event(
        state: &mut Self,
        _proxy: &ZlrTracksManagerV1,
        event: zlr_tracks_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let zlr_tracks_manager_v1::Event::ProfileChanged { profile } = event {
            state.profile_changed = Some(profile);
        }
    }
}

#[test]
fn privileged_socket_is_0600_and_isolates_globals() {
    let sock_path = temp_socket_path("shell");
    let (listener, guard) = bind_privileged_socket(&sock_path).unwrap();
    let mode = fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    // Second instance must fail while the live lock is held, without unlinking the socket.
    assert!(bind_privileged_socket(&sock_path).is_err());
    assert!(sock_path.exists());

    // Refuses to clobber a non-socket regular file.
    let regular = sock_path.parent().unwrap().join("not-a-socket");
    fs::write(&regular, b"keep").unwrap();
    assert!(bind_privileged_socket(&regular).is_err());
    assert_eq!(fs::read(&regular).unwrap(), b"keep");

    let mut display: Display<ServerState> = Display::new().unwrap();
    let mut dh = display.handle();
    dh.create_global::<ServerState, ZlrDrawerManagerV1, _>(1, ());
    dh.create_global::<ServerState, ZlrSidingManagerV1, _>(1, ());
    dh.create_global::<ServerState, ZlrAttentionManagerV1, _>(1, ());
    dh.create_global::<ServerState, ZlrPrivacyManagerV1, _>(1, ());
    dh.create_global::<ServerState, ZlrPanelCareV1, _>(1, ());
    dh.create_global::<ServerState, ZlrPbpManagerV1, _>(1, ());
    dh.create_global::<ServerState, srv_tracks::ZlrTracksManagerV1, _>(1, ());

    let saw_profile = Arc::new(Mutex::new(None));
    let mut state = ServerState {
        gate: PrivilegedClientGate::for_current_uid(),
        saw_profile: saw_profile.clone(),
    };

    // 1. Privileged client via 0600 shell socket sees all 7 globals and round-trips messages.
    let client_stream = UnixStream::connect(&sock_path).unwrap();
    let (server_stream, _) = listener.accept().unwrap();
    let creds = PeerCredentials::from_fd(server_stream.as_fd()).unwrap();
    assert_eq!(creds.uid, current_euid());
    assert!(creds.pid > 0);
    assert!(state.gate.allows(true, creds.uid, false));

    dh.insert_client(
        server_stream,
        Arc::new(TestClientData {
            via_shell_socket: true,
            peer_uid: creds.uid,
            has_security_context: false,
        }),
    )
    .unwrap();

    let priv_conn = Connection::from_socket(client_stream).unwrap();
    let mut priv_queue = priv_conn.new_event_queue();
    let priv_qh = priv_queue.handle();
    let priv_reg = priv_conn.display().get_registry(&priv_qh, ());
    let mut priv_state = ClientState::default();
    priv_conn.flush().unwrap();
    display.dispatch_clients(&mut state).unwrap();
    display.flush_clients().unwrap();
    priv_queue.dispatch_pending(&mut priv_state).unwrap();
    let _ = priv_conn.prepare_read().unwrap().read();
    priv_queue.dispatch_pending(&mut priv_state).unwrap();

    for expected in PRIVILEGED_GLOBALS {
        assert!(
            priv_state
                .globals
                .iter()
                .any(|(_, iface, _)| iface == expected),
            "privileged client missing {expected}; got {:?}",
            priv_state.globals
        );
    }

    let (name, _, ver) = priv_state
        .globals
        .iter()
        .find(|(_, iface, _)| iface == "zlr_tracks_manager_v1")
        .unwrap();
    let tracks: ZlrTracksManagerV1 = priv_reg.bind(*name, *ver, &priv_qh, ());
    tracks.set_profile(String::from("game"));
    priv_conn.flush().unwrap();
    display.dispatch_clients(&mut state).unwrap();
    display.flush_clients().unwrap();
    let _ = priv_conn.prepare_read().unwrap().read();
    priv_queue.dispatch_pending(&mut priv_state).unwrap();
    assert_eq!(saw_profile.lock().unwrap().as_deref(), Some("game"));
    assert_eq!(priv_state.profile_changed.as_deref(), Some("game"));

    // 2. Public client and sandboxed (wp_security_context_v1) client see zero zlr_* globals.
    for (via_shell, sandboxed) in [(false, false), (true, true)] {
        let (srv_fd, cli_fd) = UnixStream::pair().unwrap();
        dh.insert_client(
            srv_fd,
            Arc::new(TestClientData {
                via_shell_socket: via_shell,
                peer_uid: creds.uid,
                has_security_context: sandboxed,
            }),
        )
        .unwrap();
        let conn = Connection::from_socket(cli_fd).unwrap();
        let mut queue = conn.new_event_queue();
        let _reg = conn.display().get_registry(&queue.handle(), ());
        let mut cstate = ClientState::default();
        conn.flush().unwrap();
        display.dispatch_clients(&mut state).unwrap();
        display.flush_clients().unwrap();
        let _ = conn.prepare_read().unwrap().read();
        queue.dispatch_pending(&mut cstate).unwrap();
        assert!(
            cstate.globals.is_empty(),
            "unprivileged/sandboxed client saw globals: {:?}",
            cstate.globals
        );
    }

    // Drop removes the socket only while inode matches, and keeps the lock file inode stable.
    let mut lock_os = sock_path.as_os_str().to_os_string();
    lock_os.push(".lock");
    let lock_path = std::path::PathBuf::from(lock_os);
    drop(guard);
    assert!(!sock_path.exists());
    assert!(lock_path.exists());
    let _ = fs::remove_dir_all(sock_path.parent().unwrap());
}

#[test]
fn gate_rejects_wrong_uid_public_socket_and_sandbox() {
    let gate = PrivilegedClientGate::new(1000);
    assert!(gate.allows(true, 1000, false));
    assert!(!gate.allows(false, 1000, false));
    assert!(!gate.allows(true, 1001, false));
    assert!(!gate.allows(true, 1000, true));
}
