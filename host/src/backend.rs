//! LAN HTTP and WebSocket runtime for the native TapPad app.

use axum::{
    Json, Router,
    extract::{
        ConnectInfo, Query, State,
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use log::{info, warn};
use std::{
    collections::BTreeSet,
    io,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::{net::TcpListener, sync::Mutex, task::JoinHandle};
use tokio_rustls::rustls::ServerConfig;
use tokio_util::sync::CancellationToken;

use crate::{
    actions::{DesktopActions, platform_actions},
    authorization,
    connections::Connections,
    diagnostics::{record_action_attempt, record_action_failure, record_action_success},
    discovery,
    host_contract::current_host_contract,
    host_surface::{HostSurfaceState, host_surface_state},
    input::{InputDevice, input_capabilities},
    listener::{HostListener, PeerInfo},
    protocol::{ClientMessage, ServerMessage},
    protocol_router::{BackendEffect, ProtocolRouter},
    settings::RuntimeSettings,
    tls,
};

static CLIENT_COUNTER: AtomicU64 = AtomicU64::new(0);
const PASTE_TEXT_LIMIT_BYTES: usize = 12_000;
const PASTE_SUBMIT_DELAY: std::time::Duration = std::time::Duration::from_millis(200);

pub struct BackendRuntime {
    input: Arc<Mutex<InputDevice>>,
    actions: DesktopActions,
    router: Mutex<ProtocolRouter>,
    settings: RuntimeSettings,
    connections: Mutex<Connections>,
}

pub struct RunningBackend {
    pub shutdown: CancellationToken,
    pub task: JoinHandle<()>,
}

impl BackendRuntime {
    pub fn new(settings: RuntimeSettings) -> io::Result<Self> {
        let input = Arc::new(Mutex::new(InputDevice::new()?));
        Ok(Self {
            input,
            actions: platform_actions(),
            router: Mutex::new(ProtocolRouter::new()),
            settings,
            connections: Mutex::new(Connections::default()),
        })
    }

    pub fn settings(&self) -> &RuntimeSettings {
        &self.settings
    }
}

pub fn spawn(
    listener: HostListener,
    runtime: BackendRuntime,
) -> Result<RunningBackend, Box<dyn std::error::Error + Send + Sync>> {
    let addr = axum::serve::Listener::local_addr(&listener)?.addr;
    let shutdown = CancellationToken::new();
    let shutdown_for_task = shutdown.clone();
    let state = Arc::new(runtime);
    let discovery = tokio::spawn(discovery::run(state.settings().clone(), shutdown.clone()));

    let app = Router::new()
        .route("/ws", get(ws_handler))
        .route("/api/host-state", get(api_host_state))
        .route("/api/local-state", get(api_local_state))
        .route("/api/disconnect", post(api_disconnect))
        .with_state(state);

    let task = tokio::spawn(async move {
        info!("TapPad backend listening on https://{addr} (plain HTTP on loopback only)");
        let result = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<PeerInfo>(),
        )
        .with_graceful_shutdown(shutdown_for_task.cancelled_owned())
        .await;

        if let Err(error) = result {
            warn!("TapPad backend stopped with error: {error}");
        }

        let _ = discovery.await;
    });

    Ok(RunningBackend { shutdown, task })
}

pub async fn bind(
    settings: &RuntimeSettings,
    tls_config: Arc<ServerConfig>,
) -> io::Result<HostListener> {
    let addr: SocketAddr = format!("{}:{}", settings.bind_host, settings.port)
        .parse()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    HostListener::new(TcpListener::bind(addr).await?, tls_config)
}

async fn api_host_state(State(state): State<Arc<BackendRuntime>>) -> Json<HostSurfaceState> {
    Json(current_host_state(&state).await)
}

async fn current_host_state(state: &BackendRuntime) -> HostSurfaceState {
    let mut host_state = host_surface_state(state.settings(), true, None, false, true, None);
    host_state.authorization = authorization::current_state().await;
    host_state
}

fn local_authorized(peer: SocketAddr, headers: &HeaderMap, token: &str) -> bool {
    peer.ip().is_loopback()
        && headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            == Some(format!("Bearer {token}").as_str())
}
async fn api_local_state(
    ConnectInfo(peer): ConnectInfo<PeerInfo>,
    headers: HeaderMap,
    State(state): State<Arc<BackendRuntime>>,
) -> Response {
    if !local_authorized(peer.addr, &headers, &state.settings.token) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut host_state = host_surface_state(state.settings(), true, None, false, true, None);
    host_state.authorization = authorization::current_state().await;
    let mut value = serde_json::to_value(host_state).unwrap();
    let connections = state.connections.lock().await;
    value["clients"] =
        serde_json::to_value(connections.clients.values().collect::<Vec<_>>()).unwrap();
    value["rejectedPairings"] = connections.rejected_pairings.into();
    value["lastRejectedAt"] = serde_json::json!(connections.last_rejected_at);
    Json(value).into_response()
}
#[derive(serde::Deserialize)]
struct DisconnectQuery {
    id: String,
}
async fn api_disconnect(
    ConnectInfo(peer): ConnectInfo<PeerInfo>,
    headers: HeaderMap,
    Query(query): Query<DisconnectQuery>,
    State(state): State<Arc<BackendRuntime>>,
) -> Response {
    if !local_authorized(peer.addr, &headers, &state.settings.token) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let connections = state.connections.lock().await;
    if let Some(client) = connections.clients.get(&query.id) {
        client.disconnect.cancel();
        Json(serde_json::json!({"disconnected": true, "pairingRevoked": false})).into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(state): State<Arc<BackendRuntime>>,
) -> impl IntoResponse {
    let host_proof = match socket_auth(&headers, &state.settings) {
        Some(proof) => proof,
        None => {
            state.connections.lock().await.reject();
            return (StatusCode::FORBIDDEN, "Forbidden").into_response();
        }
    };

    ws.on_upgrade(move |socket| handle_socket(socket, state, host_proof))
}

/// Accepts a WebSocket only when the `TapPad-Binding` header binds the pairing token to this Host
/// certificate, and returns the Host's answering proof for `ready`.
fn socket_auth(headers: &HeaderMap, settings: &RuntimeSettings) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?;
    let (nonce, proof) = tls::parse_binding(value.to_str().ok()?)?;
    tls::verify_client_proof(&settings.token, &settings.tls_fingerprint, nonce, proof)
        .then(|| tls::host_proof(&settings.token, &settings.tls_fingerprint, nonce))
}

async fn handle_socket(mut socket: WebSocket, state: Arc<BackendRuntime>, host_proof: String) {
    let client_id = format!("client-{}", CLIENT_COUNTER.fetch_add(1, Ordering::SeqCst));
    info!("client connected: {client_id}");
    let mut client_input = ClientInputState::default();
    let disconnect = state.connections.lock().await.add(client_id.clone());

    let mut ready = ServerMessage::ready(state.settings.hostname.clone(), current_host_contract());
    if let ServerMessage::Ready {
        host_proof: slot, ..
    } = &mut ready
    {
        *slot = Some(host_proof);
    }
    let _ = socket
        .send(WsMessage::Text(
            serde_json::to_string(&ready).unwrap_or_default().into(),
        ))
        .await;

    loop {
        let message = tokio::select! {
            _ = disconnect.cancelled() => {
                send_server_message(&mut socket, ServerMessage::Disconnected { message: "Host disconnected this session. Tap Reconnect to connect again; pairing is retained.".into() }).await;
                let _ = socket.send(WsMessage::Close(None)).await;
                break;
            },
            message = socket.recv() => match message { Some(Ok(message)) => message, _ => break },
        };
        let text = match message {
            WsMessage::Text(text) => text,
            _ => continue,
        };

        let message: ClientMessage = match serde_json::from_str(&text) {
            Ok(message) => message,
            Err(_error) => {
                // Messages may contain an authorization password. Never include raw input in logs.
                warn!("invalid JSON from {client_id}");
                send_server_message(
                    &mut socket,
                    ServerMessage::error(
                        "invalid_message",
                        "Message was rejected: invalid message.",
                    ),
                )
                .await;
                continue;
            }
        };

        match message {
            ClientMessage::ClientInfo { name } => {
                state.connections.lock().await.identify(&client_id, &name);
                continue;
            }
            ClientMessage::HostState => {
                let host_state = Box::new(current_host_state(&state).await);
                send_server_message(&mut socket, ServerMessage::HostState { state: host_state })
                    .await;
                continue;
            }
            _ => {}
        }
        state.connections.lock().await.input(&client_id);
        let effect = state.router.lock().await.route(&client_id, message);
        if let Some(effect) = effect
            && let Some(error) =
                apply_backend_effect(Arc::clone(&state), &client_id, effect, &mut client_input)
                    .await
        {
            send_server_message(&mut socket, error).await;
        }
    }

    state.connections.lock().await.clients.remove(&client_id);
    release_client_input(&state.input, &client_id, &mut client_input).await;
    info!("client disconnected: {client_id}");
}

#[derive(Debug, Default)]
struct ClientInputState {
    held_buttons: BTreeSet<String>,
    held_keys: BTreeSet<String>,
}

impl ClientInputState {
    fn is_held(&self, effect: &BackendEffect) -> bool {
        match effect {
            BackendEffect::PointerButton { button, down: true } => {
                self.held_buttons.contains(button)
            }
            BackendEffect::Key { code, down: true } => self.held_keys.contains(code),
            _ => false,
        }
    }

    fn record(&mut self, effect: &BackendEffect) {
        match effect {
            BackendEffect::PointerButton { button, down } => {
                if *down {
                    self.held_buttons.insert(button.clone());
                } else {
                    self.held_buttons.remove(button);
                }
            }
            BackendEffect::Key { code, down } => {
                if *down {
                    self.held_keys.insert(code.clone());
                } else {
                    self.held_keys.remove(code);
                }
            }
            _ => {}
        }
    }

    fn drain_releases(&mut self) -> Vec<BackendEffect> {
        let buttons = std::mem::take(&mut self.held_buttons);
        let keys = std::mem::take(&mut self.held_keys);
        let mut releases = buttons
            .into_iter()
            .map(|button| BackendEffect::PointerButton {
                button,
                down: false,
            })
            .collect::<Vec<_>>();

        releases.extend(
            keys.iter()
                .filter(|code| !matches!(code.as_str(), "MetaLeft" | "MetaRight"))
                .cloned()
                .map(|code| BackendEffect::Key { code, down: false }),
        );
        releases.extend(
            keys.into_iter()
                .filter(|code| matches!(code.as_str(), "MetaLeft" | "MetaRight"))
                .map(|code| BackendEffect::Key { code, down: false }),
        );
        releases
    }
}

async fn send_server_message(socket: &mut WebSocket, message: ServerMessage) {
    let Ok(message) = serde_json::to_string(&message) else {
        return;
    };
    let _ = socket.send(WsMessage::Text(message.into())).await;
}

async fn apply_backend_effect(
    state: Arc<BackendRuntime>,
    client_id: &str,
    effect: BackendEffect,
    client_input: &mut ClientInputState,
) -> Option<ServerMessage> {
    if client_input.is_held(&effect) {
        return None;
    }

    match effect {
        BackendEffect::Move { dx, dy } => {
            if let Err(error) = state.input.lock().await.move_rel(dx, dy) {
                warn!("move failed: {error}");
                return Some(input_error("move", error));
            }
        }
        BackendEffect::Wheel { dy } => {
            if let Err(error) = state.input.lock().await.scroll(dy) {
                warn!("scroll failed: {error}");
                return Some(input_error("wheel", error));
            }
        }
        BackendEffect::Click {
            button,
            click_count,
        } => {
            if let Err(error) = state.input.lock().await.click(&button, click_count) {
                warn!("click failed: {error}");
                return Some(input_error("click", error));
            }
        }
        BackendEffect::PointerButton { button, down } => {
            let capability = input_capabilities().pointer_button;
            if !capability.is_supported() {
                return Some(ServerMessage::error(
                    "unsupported_input",
                    capability
                        .note
                        .unwrap_or("Pointer button hold is unavailable on this target backend."),
                ));
            }
            let effect = BackendEffect::PointerButton {
                button: button.clone(),
                down,
            };
            if let Err(error) = state.input.lock().await.button(&button, down) {
                warn!("pointer button failed: {error}");
                return Some(input_error("pointerButton", error));
            }
            client_input.record(&effect);
        }
        BackendEffect::Key { code, down } => {
            let effect = BackendEffect::Key {
                code: code.clone(),
                down,
            };
            if let Err(error) = state.input.lock().await.key(&code, down) {
                warn!("key failed: {error}");
                return Some(input_error("key", error));
            }
            client_input.record(&effect);
        }
        BackendEffect::Text { value, submit } => {
            // Phone text is always pasted: typed keys pass through the desktop input method
            // (fcitx5 pinyin turns ASCII into candidates and full-width punctuation).
            tokio::spawn(async move {
                if let Err(error) = do_paste(state.input.clone(), value).await {
                    warn!("text paste failed: {error}");
                    return;
                }
                if submit {
                    // Wayland apps fetch pasted text asynchronously; let it land before Enter.
                    tokio::time::sleep(PASTE_SUBMIT_DELAY).await;
                    if let Err(error) = state.input.lock().await.tap("Enter") {
                        warn!("text submit failed: {error}");
                    }
                }
            });
        }
        BackendEffect::Authorize { password } => {
            if !authorization::valid_password(&password) {
                return Some(ServerMessage::authorization_result(
                    "blocked",
                    "Authorization passwords must be non-empty ASCII and at most 1024 bytes.",
                ));
            }
            let mut input = state.input.lock().await;
            if !authorization::current_state().await.request_active {
                return Some(ServerMessage::authorization_result(
                    "blocked",
                    "No visible Omarchy authorization request is active.",
                ));
            }

            if let Err(error) = input.type_text(&password).and_then(|()| input.tap("Enter")) {
                warn!("authorization input failed: {error}");
                return Some(ServerMessage::authorization_result(
                    "failed",
                    format!("Authorization input failed: {error}"),
                ));
            }
            info!("authorization input submitted for {client_id}");
            return Some(ServerMessage::authorization_result(
                "submitted",
                "Authorization input was submitted to the visible Omarchy request.",
            ));
        }
        BackendEffect::Paste { value } => {
            let input = state.input.clone();
            tokio::spawn(async move {
                if let Err(error) = do_paste(input, value).await {
                    warn!("paste failed: {error}");
                }
            });
        }
        BackendEffect::Cmd { action } => {
            if let Err(error) = state.actions.validate(&action) {
                let code = match error {
                    crate::actions::ActionError::Unknown { .. } => "unknown_action",
                    _ => "unavailable_action",
                };
                return Some(ServerMessage::error(code, error.to_string()));
            }
            let state = Arc::clone(&state);
            let client_id = client_id.to_string();
            tokio::spawn(async move {
                record_action_attempt(&action);
                match state.actions.run(&action).await {
                    Ok(()) => record_action_success(&action),
                    Err(error) => {
                        record_action_failure(&action, &error.to_string());
                        warn!("cmd failed for {client_id} ({action}): {error}");
                    }
                };
            });
        }
    }
    None
}

fn input_error(operation: &'static str, error: io::Error) -> ServerMessage {
    ServerMessage::error("input_failed", format!("{operation} input failed: {error}"))
}

async fn release_client_input(
    input: &Arc<Mutex<InputDevice>>,
    client_id: &str,
    client_input: &mut ClientInputState,
) {
    for effect in client_input.drain_releases() {
        let result = match effect {
            BackendEffect::PointerButton { button, .. } => {
                input.lock().await.button(&button, false)
            }
            BackendEffect::Key { code, .. } => input.lock().await.key(&code, false),
            _ => continue,
        };
        if let Err(error) = result {
            warn!("disconnect cleanup failed for {client_id}: {error}");
        }
    }
}

async fn do_paste(
    input: Arc<Mutex<InputDevice>>,
    text: String,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let text = truncate_to_char_boundary(text, PASTE_TEXT_LIMIT_BYTES);

    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    let mut child = tokio::process::Command::new("wl-copy")
        .arg("--type")
        .arg("text/plain;charset=utf-8")
        .stdin(Stdio::piped())
        .spawn()?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes()).await?;
        stdin.shutdown().await?;
    }

    let status = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait()).await;
    match status {
        Ok(Ok(status)) if status.success() => {}
        Ok(Ok(_)) => return Err("wl-copy failed".into()),
        Ok(Err(error)) => return Err(error.into()),
        Err(_) => {
            child.kill().await.ok();
            return Err("wl-copy timeout".into());
        }
    }

    let mut child_primary = tokio::process::Command::new("wl-copy")
        .arg("--primary")
        .stdin(Stdio::piped())
        .spawn()?;

    if let Some(mut stdin) = child_primary.stdin.take() {
        stdin.write_all(text.as_bytes()).await?;
        stdin.shutdown().await?;
    }
    let primary_status =
        tokio::time::timeout(std::time::Duration::from_secs(2), child_primary.wait()).await;
    if primary_status.is_err() {
        child_primary.kill().await.ok();
    }

    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    send_paste_shortcut(&input, "ShiftLeft").await
}

async fn send_paste_shortcut(
    input: &Arc<Mutex<InputDevice>>,
    modifier: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let paste_key = if modifier == "ShiftLeft" {
        "Insert"
    } else {
        "KeyV"
    };
    {
        let mut input = input.lock().await;
        input.key(modifier, true)?;
        input.key(paste_key, true)?;
    }
    tokio::time::sleep(std::time::Duration::from_millis(35)).await;
    {
        input.lock().await.key(paste_key, false)?;
    }
    tokio::time::sleep(std::time::Duration::from_millis(35)).await;
    {
        input.lock().await.key(modifier, false)?;
    }
    Ok(())
}

fn truncate_to_char_boundary(text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }

    let mut limit = max_bytes;
    while limit > 0 && !text.is_char_boundary(limit) {
        limit -= 1;
    }
    text[..limit].to_string()
}

#[cfg(test)]
mod tests {
    use super::{
        BackendEffect, ClientInputState, PASTE_TEXT_LIMIT_BYTES, truncate_to_char_boundary,
    };
    use super::{HeaderMap, header, local_authorized, socket_auth};
    use crate::{settings::RuntimeSettings, tls};

    #[test]
    fn websocket_requires_a_token_bound_to_this_host_certificate() {
        let settings = RuntimeSettings {
            bind_host: "0.0.0.0".into(),
            port: 8765,
            token: "pair-token".into(),
            host_id: "host-id".into(),
            hostname: "desktop".into(),
            launch_at_login: false,
            lan_host: None,
            tls_fingerprint: "ab".repeat(32),
        };
        let nonce = "AAAAAAAAAAAAAAAAAAAAAA";
        let with_auth = |value: String| {
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, value.parse().unwrap());
            socket_auth(&headers, &settings)
        };

        let proof = tls::client_proof("pair-token", &settings.tls_fingerprint, nonce);
        assert_eq!(
            with_auth(format!("TapPad-Binding {nonce}.{proof}")),
            Some(tls::host_proof(
                "pair-token",
                &settings.tls_fingerprint,
                nonce
            ))
        );
        // A proof made against an intercepting certificate is useless at the real Host.
        let relayed = tls::client_proof("pair-token", &"cd".repeat(32), nonce);
        assert!(with_auth(format!("TapPad-Binding {nonce}.{relayed}")).is_none());
        let wrong_token = tls::client_proof("other", &settings.tls_fingerprint, nonce);
        assert!(with_auth(format!("TapPad-Binding {nonce}.{wrong_token}")).is_none());
        assert!(with_auth("Bearer pair-token".into()).is_none());
        assert!(socket_auth(&HeaderMap::new(), &settings).is_none());
    }

    #[test]
    fn local_controls_require_loopback_and_pairing_credential() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            "Bearer fixture-only".parse().unwrap(),
        );
        assert!(local_authorized(
            "127.0.0.1:1234".parse().unwrap(),
            &headers,
            "fixture-only"
        ));
        assert!(!local_authorized(
            "192.168.100.184:1234".parse().unwrap(),
            &headers,
            "fixture-only"
        ));
        assert!(!local_authorized(
            "127.0.0.1:1234".parse().unwrap(),
            &HeaderMap::new(),
            "fixture-only"
        ));
    }

    #[test]
    fn paste_text_is_truncated_to_byte_limit() {
        let text = "a".repeat(PASTE_TEXT_LIMIT_BYTES + 1);

        let truncated = truncate_to_char_boundary(text, PASTE_TEXT_LIMIT_BYTES);

        assert_eq!(truncated.len(), PASTE_TEXT_LIMIT_BYTES);
    }

    #[test]
    fn paste_text_truncation_preserves_utf8_boundaries() {
        let mut text = "a".repeat(PASTE_TEXT_LIMIT_BYTES - 1);
        text.push('好');

        let truncated = truncate_to_char_boundary(text, PASTE_TEXT_LIMIT_BYTES);

        assert_eq!(truncated.len(), PASTE_TEXT_LIMIT_BYTES - 1);
        assert!(truncated.is_char_boundary(truncated.len()));
    }

    #[test]
    fn disconnect_cleanup_releases_pointer_before_super() {
        let mut state = ClientInputState::default();
        state.record(&BackendEffect::Key {
            code: "MetaLeft".to_string(),
            down: true,
        });
        state.record(&BackendEffect::PointerButton {
            button: "left".to_string(),
            down: true,
        });

        assert_eq!(
            state.drain_releases(),
            vec![
                BackendEffect::PointerButton {
                    button: "left".to_string(),
                    down: false,
                },
                BackendEffect::Key {
                    code: "MetaLeft".to_string(),
                    down: false,
                },
            ]
        );
    }
}
