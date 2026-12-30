//! Lamproom privileged Wayland protocol suite and shell socket security guard.

pub mod security;

/// All privileged Wayland global interface names advertised on `roadbed-shell.sock`.
pub const PRIVILEGED_GLOBALS: &[&str] = &[
    "zlr_drawer_manager_v1",
    "zlr_siding_manager_v1",
    "zlr_attention_manager_v1",
    "zlr_privacy_manager_v1",
    "zlr_panel_care_v1",
    "zlr_pbp_manager_v1",
    "zlr_tracks_manager_v1",
];

#[cfg(feature = "server")]
pub mod server {
    pub mod drawer {
        use wayland_server;
        use wayland_server::protocol::*;

        pub mod __interfaces {
            use wayland_server::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/lamproom-drawer-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_server_code!("protocols/lamproom-drawer-v1.xml");
    }

    pub mod siding {
        use wayland_server;

        pub mod __interfaces {
            wayland_scanner::generate_interfaces!("protocols/lamproom-siding-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_server_code!("protocols/lamproom-siding-v1.xml");
    }

    pub mod attention {
        use wayland_server;
        use wayland_server::protocol::*;

        pub mod __interfaces {
            use wayland_server::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/lamproom-attention-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_server_code!("protocols/lamproom-attention-v1.xml");
    }

    pub mod privacy {
        use wayland_server;
        use wayland_server::protocol::*;

        pub mod __interfaces {
            use wayland_server::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/lamproom-privacy-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_server_code!("protocols/lamproom-privacy-v1.xml");
    }

    pub mod panel_care {
        use wayland_server;

        pub mod __interfaces {
            wayland_scanner::generate_interfaces!("protocols/lamproom-panel-care-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_server_code!("protocols/lamproom-panel-care-v1.xml");
    }

    pub mod pbp {
        use wayland_server;

        pub mod __interfaces {
            wayland_scanner::generate_interfaces!("protocols/lamproom-pbp-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_server_code!("protocols/lamproom-pbp-v1.xml");
    }

    pub mod tracks {
        use wayland_server;

        pub mod __interfaces {
            wayland_scanner::generate_interfaces!("protocols/lamproom-tracks-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_server_code!("protocols/lamproom-tracks-v1.xml");
    }
}

#[cfg(feature = "client")]
pub mod client {
    pub mod drawer {
        use wayland_client;
        use wayland_client::protocol::*;

        pub mod __interfaces {
            use wayland_client::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/lamproom-drawer-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_client_code!("protocols/lamproom-drawer-v1.xml");
    }

    pub mod siding {
        use wayland_client;

        pub mod __interfaces {
            wayland_scanner::generate_interfaces!("protocols/lamproom-siding-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_client_code!("protocols/lamproom-siding-v1.xml");
    }

    pub mod attention {
        use wayland_client;
        use wayland_client::protocol::*;

        pub mod __interfaces {
            use wayland_client::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/lamproom-attention-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_client_code!("protocols/lamproom-attention-v1.xml");
    }

    pub mod privacy {
        use wayland_client;
        use wayland_client::protocol::*;

        pub mod __interfaces {
            use wayland_client::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/lamproom-privacy-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_client_code!("protocols/lamproom-privacy-v1.xml");
    }

    pub mod panel_care {
        use wayland_client;

        pub mod __interfaces {
            wayland_scanner::generate_interfaces!("protocols/lamproom-panel-care-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_client_code!("protocols/lamproom-panel-care-v1.xml");
    }

    pub mod pbp {
        use wayland_client;

        pub mod __interfaces {
            wayland_scanner::generate_interfaces!("protocols/lamproom-pbp-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_client_code!("protocols/lamproom-pbp-v1.xml");
    }

    pub mod tracks {
        use wayland_client;

        pub mod __interfaces {
            wayland_scanner::generate_interfaces!("protocols/lamproom-tracks-v1.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_client_code!("protocols/lamproom-tracks-v1.xml");
    }
}
