//! Local-network discovery for TapPad clients.
//!
//! On Omarchy the Host registers its service with avahi-daemon over D-Bus, so the machine keeps a
//! single mDNS responder and the SRV record points at the system host name. Only when
//! avahi-daemon is unavailable at startup does the Host fall back to its own responder.

use std::sync::Mutex;

use log::{info, warn};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use tokio_util::sync::CancellationToken;

use crate::settings::RuntimeSettings;

pub const SERVICE_TYPE: &str = "_tappad._tcp.local.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryStatus {
    /// avahi-daemon publishes the service under this instance name.
    Avahi(String),
    /// Avahi mode, waiting for avahi-daemon to start or finish registering.
    AvahiWaiting(String),
    /// avahi-daemon was unavailable at startup; the built-in responder publishes the service.
    Builtin,
    Failed(String),
}

static STATUS: Mutex<Option<DiscoveryStatus>> = Mutex::new(None);
static PUBLISHED_HOST: Mutex<Option<String>> = Mutex::new(None);

/// How this process currently publishes the Host; `None` when it does not publish at all.
pub fn status() -> Option<DiscoveryStatus> {
    STATUS.lock().unwrap().clone()
}

fn set_status(status: DiscoveryStatus) {
    *STATUS.lock().unwrap() = Some(status);
}

/// The `.local` name avahi-daemon publishes for this machine, which differs from the OS host
/// name after avahi resolves a host name collision. `None` until it is known.
pub fn published_host() -> Option<String> {
    PUBLISHED_HOST.lock().unwrap().clone()
}

fn set_published_host(host: String) {
    *PUBLISHED_HOST.lock().unwrap() = Some(host);
}

/// Asks avahi-daemon for the name it publishes, for processes that do not publish the Host.
pub async fn load_published_host() {
    #[cfg(target_os = "linux")]
    match tokio::time::timeout(std::time::Duration::from_secs(2), avahi::host_name()).await {
        Ok(Ok(host)) => set_published_host(host),
        Ok(Err(error)) => log::debug!("avahi-daemon host name unavailable: {error}"),
        Err(_) => log::debug!("avahi-daemon did not report its host name in time"),
    }
}

/// Publishes the Host until `shutdown` is cancelled.
pub async fn run(settings: RuntimeSettings, shutdown: CancellationToken) {
    #[cfg(target_os = "linux")]
    match avahi::connect().await {
        Ok(connection) => return avahi::run(connection, &settings, shutdown).await,
        Err(error) => {
            info!("avahi-daemon unavailable ({error}); using the built-in mDNS responder")
        }
    }

    match publish_builtin(&settings) {
        Ok(daemon) => {
            set_status(DiscoveryStatus::Builtin);
            shutdown.cancelled().await;
            if let Err(error) = daemon.shutdown() {
                warn!("TapPad mDNS shutdown failed: {error}");
            }
        }
        Err(error) => {
            warn!("TapPad mDNS publication unavailable: {error}");
            set_status(DiscoveryStatus::Failed(error.to_string()));
        }
    }
}

fn publish_builtin(
    settings: &RuntimeSettings,
) -> Result<ServiceDaemon, Box<dyn std::error::Error + Send + Sync>> {
    let host = settings.local_hostname();
    let properties = txt_properties(settings, &host);
    let service = ServiceInfo::new(
        SERVICE_TYPE,
        &instance_name(&settings.hostname),
        &format!("{host}."),
        (),
        settings.port,
        properties.as_slice(),
    )?
    .enable_addr_auto();
    let daemon = ServiceDaemon::new()?;
    daemon.register(service)?;
    Ok(daemon)
}

/// TXT record of the service; `host` is the `.local` name its SRV record points at.
fn txt_properties(settings: &RuntimeSettings, host: &str) -> Vec<(&'static str, String)> {
    let mut properties = vec![
        ("id", settings.host_id.clone()),
        ("name", settings.hostname.clone()),
        ("host", host.to_string()),
        ("path", "/".to_string()),
        ("auth", "token".to_string()),
        // Discovery is only a route; clients trust the pinned certificate, never this record.
        ("tls", "1".to_string()),
        ("version", "2".to_string()),
    ];
    if let Some(lan_host) = settings.lan_host {
        properties.push(("ipv4", lan_host.to_string()));
    }
    properties
}

fn instance_name(hostname: &str) -> String {
    let hostname = hostname.trim().trim_end_matches('.');
    let hostname = hostname.strip_suffix(".local").unwrap_or(hostname);
    let name = format!("TapPad on {hostname}");
    let mut end = name.len().min(63);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_string()
}

#[cfg(target_os = "linux")]
mod avahi {
    //! Registration through avahi-daemon's D-Bus API. An entry group lives only as long as
    //! avahi-daemon, so the service is registered again whenever the daemon restarts or its
    //! host name changes.

    use futures::StreamExt;
    use log::{info, warn};
    use tokio_util::sync::CancellationToken;
    use zbus::{Connection, fdo::DBusProxy};

    use super::{DiscoveryStatus, instance_name, set_published_host, set_status, txt_properties};
    use crate::settings::RuntimeSettings;

    const AVAHI: &str = "org.freedesktop.Avahi";
    const COLLISION_ERROR: &str = "org.freedesktop.Avahi.CollisionError";
    const SERVICE_TYPE: &str = "_tappad._tcp";
    const IF_UNSPEC: i32 = -1;
    const PROTO_UNSPEC: i32 = -1;
    const SERVER_RUNNING: i32 = 2;
    const GROUP_ESTABLISHED: i32 = 2;
    const GROUP_COLLISION: i32 = 3;
    const GROUP_FAILURE: i32 = 4;

    mod server {
        #[zbus::proxy(
            interface = "org.freedesktop.Avahi.Server",
            default_service = "org.freedesktop.Avahi",
            default_path = "/"
        )]
        pub trait Server {
            fn get_state(&self) -> zbus::Result<i32>;
            fn get_host_name_fqdn(&self) -> zbus::Result<String>;
            fn get_alternative_service_name(&self, name: &str) -> zbus::Result<String>;
            fn entry_group_new(&self) -> zbus::Result<zbus::zvariant::OwnedObjectPath>;
            #[zbus(signal)]
            fn state_changed(&self, state: i32, error: &str) -> zbus::Result<()>;
        }
    }

    mod group {
        #[zbus::proxy(
            interface = "org.freedesktop.Avahi.EntryGroup",
            default_service = "org.freedesktop.Avahi"
        )]
        pub trait EntryGroup {
            #[allow(clippy::too_many_arguments)]
            fn add_service(
                &self,
                interface: i32,
                protocol: i32,
                flags: u32,
                name: &str,
                service_type: &str,
                domain: &str,
                host: &str,
                port: u16,
                txt: Vec<Vec<u8>>,
            ) -> zbus::Result<()>;
            fn commit(&self) -> zbus::Result<()>;
            fn free(&self) -> zbus::Result<()>;
            #[zbus(signal)]
            fn state_changed(&self, state: i32, error: &str) -> zbus::Result<()>;
        }
    }

    use group::{EntryGroupProxy, StateChangedStream as GroupStates};
    use server::ServerProxy;

    /// Connects to the system bus and checks that avahi-daemon answers.
    pub async fn connect() -> zbus::Result<Connection> {
        let connection = Connection::system().await?;
        ServerProxy::new(&connection).await?.get_state().await?;
        Ok(connection)
    }

    pub async fn host_name() -> zbus::Result<String> {
        let connection = Connection::system().await?;
        ServerProxy::new(&connection)
            .await?
            .get_host_name_fqdn()
            .await
    }

    pub async fn run(
        connection: Connection,
        settings: &RuntimeSettings,
        shutdown: CancellationToken,
    ) {
        if let Err(error) = maintain(&connection, settings, &shutdown).await {
            warn!("TapPad Avahi registration stopped: {error}");
            set_status(DiscoveryStatus::Failed(format!(
                "Avahi registration stopped: {error}"
            )));
        }
    }

    async fn maintain(
        connection: &Connection,
        settings: &RuntimeSettings,
        shutdown: &CancellationToken,
    ) -> zbus::Result<()> {
        let dbus = DBusProxy::new(connection).await?;
        let mut owners = dbus
            .receive_name_owner_changed_with_args(&[(0, AVAHI)])
            .await?;
        let mut name = instance_name(&settings.hostname);

        loop {
            set_status(DiscoveryStatus::AvahiWaiting(
                "registering with avahi-daemon".to_string(),
            ));
            let server = ServerProxy::new(connection).await?;
            let mut server_states = server.receive_state_changed().await?;
            let mut registration = match register(connection, &server, settings, &mut name).await {
                Ok(registration) => registration,
                Err(error) => {
                    warn!("TapPad Avahi registration failed: {error}");
                    set_status(DiscoveryStatus::AvahiWaiting(format!(
                        "avahi-daemon registration failed: {error}"
                    )));
                    None
                }
            };

            // Wait until the registration has to be made again.
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => {
                        free(registration).await;
                        return Ok(());
                    }
                    Some(change) = owners.next() => {
                        if change.args()?.new_owner().is_some() {
                            info!("avahi-daemon restarted; registering TapPad again");
                            break;
                        }
                        // The daemon took its entry groups with it.
                        registration = None;
                        set_status(DiscoveryStatus::AvahiWaiting(
                            "avahi-daemon stopped; waiting for it to return".to_string(),
                        ));
                    }
                    Some(signal) = server_states.next() => {
                        if signal.args()?.state == SERVER_RUNNING {
                            break;
                        }
                        // avahi-daemon is renaming the host; services follow once it runs again.
                        free(registration.take()).await;
                        set_status(DiscoveryStatus::AvahiWaiting(
                            "avahi-daemon is choosing a host name".to_string(),
                        ));
                    }
                    Some(signal) = next_group_state(&mut registration) => {
                        let args = signal.args()?;
                        match args.state {
                            GROUP_ESTABLISHED => {
                                info!("TapPad published via avahi-daemon as \"{name}\"");
                                set_status(DiscoveryStatus::Avahi(name.clone()));
                            }
                            GROUP_COLLISION => {
                                name = server.get_alternative_service_name(&name).await?;
                                info!("TapPad service name taken; retrying as \"{name}\"");
                                free(registration.take()).await;
                                break;
                            }
                            GROUP_FAILURE => {
                                warn!("avahi-daemon failed to publish TapPad: {}", args.error);
                                set_status(DiscoveryStatus::Failed(format!(
                                    "avahi-daemon failed to publish the service: {}",
                                    args.error
                                )));
                            }
                            _ => {}
                        }
                    }
                }
            }
            free(registration).await;
        }
    }

    type Registration = (EntryGroupProxy<'static>, GroupStates);

    /// Registers the service; `None` until avahi-daemon is running. Renames `name` on a
    /// collision with a service registered on this machine.
    async fn register(
        connection: &Connection,
        server: &ServerProxy<'static>,
        settings: &RuntimeSettings,
        name: &mut String,
    ) -> zbus::Result<Option<Registration>> {
        if server.get_state().await? != SERVER_RUNNING {
            return Ok(None);
        }
        let host = server.get_host_name_fqdn().await?;
        set_published_host(host.clone());
        let txt: Vec<Vec<u8>> = txt_properties(settings, &host)
            .into_iter()
            .map(|(key, value)| format!("{key}={value}").into_bytes())
            .collect();

        loop {
            let group = EntryGroupProxy::builder(connection)
                .path(server.entry_group_new().await?)?
                .build()
                .await?;
            // Subscribe before committing so the result of this registration is never missed.
            let states = group.receive_state_changed().await?;
            let added = async {
                group
                    .add_service(
                        IF_UNSPEC,
                        PROTO_UNSPEC,
                        0,
                        name,
                        SERVICE_TYPE,
                        "",
                        // Empty host: the SRV record points at avahi-daemon's own host name.
                        "",
                        settings.port,
                        txt.clone(),
                    )
                    .await?;
                group.commit().await
            }
            .await;
            match added {
                Ok(()) => return Ok(Some((group, states))),
                Err(error) => {
                    let _ = group.free().await;
                    match &error {
                        zbus::Error::MethodError(error_name, _, _)
                            if error_name.as_str() == COLLISION_ERROR =>
                        {
                            *name = server.get_alternative_service_name(name).await?;
                        }
                        _ => return Err(error),
                    }
                }
            }
        }
    }

    async fn next_group_state(
        registration: &mut Option<Registration>,
    ) -> Option<group::StateChanged> {
        match registration {
            Some((_, states)) => states.next().await,
            None => std::future::pending().await,
        }
    }

    async fn free(registration: Option<Registration>) {
        if let Some((group, _)) = registration {
            // Fails harmlessly when avahi-daemon already dropped the group.
            let _ = group.free().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_name_is_bounded_for_dns_sd() {
        let name = instance_name(&"x".repeat(100));

        assert_eq!(name.chars().count(), 63);
        assert!(name.starts_with("TapPad on "));
    }

    #[test]
    fn instance_name_hides_the_local_suffix() {
        assert_eq!(
            instance_name("mise-omarchy.local."),
            "TapPad on mise-omarchy"
        );
    }

    #[test]
    fn instance_name_is_bounded_by_bytes_without_splitting_utf8() {
        let name = instance_name(&"主机".repeat(40));

        assert!(name.len() <= 63);
        assert!(name.starts_with("TapPad on "));
    }

    #[test]
    fn txt_record_points_clients_at_the_published_host() {
        let settings = RuntimeSettings {
            bind_host: "0.0.0.0".to_string(),
            port: 8765,
            token: "secret-token".to_string(),
            host_id: "host-id".to_string(),
            hostname: "workstation".to_string(),
            launch_at_login: false,
            lan_host: Some("192.168.1.20".parse().unwrap()),
            tls_fingerprint: "ab".repeat(32),
        };

        let txt = txt_properties(&settings, "workstation-2.local");
        let value = |key| txt.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str());

        assert_eq!(value("host"), Some("workstation-2.local"));
        assert_eq!(value("id"), Some("host-id"));
        assert_eq!(value("name"), Some("workstation"));
        assert_eq!(value("ipv4"), Some("192.168.1.20"));
        assert!(txt.iter().all(|(_, v)| !v.contains("secret-token")));
    }
}
