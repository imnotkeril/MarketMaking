//! WebSocket fan-out (`GET /ws?token=...`, ADR-004): validates the JWT from
//! the query string (browser `WebSocket` cannot set headers), then forwards
//! pre-encoded msgpack frames from the aggregator's broadcast channel.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use tokio::sync::broadcast;
use tracing::{debug, info};

use crate::auth;
use crate::ApiDeps;

#[derive(Debug, Deserialize)]
pub struct WsQuery {
    pub token: Option<String>,
}

/// `GET /ws?token=<jwt>`
pub async fn ws_upgrade(
    State(deps): State<Arc<ApiDeps>>,
    Query(query): Query<WsQuery>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let Some(token) = query.token else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if auth::validate_token(&token, &deps.cfg.jwt_secret).is_err() {
        return StatusCode::UNAUTHORIZED.into_response();
    }

    let rx = deps.out_tx.subscribe();
    upgrade.on_upgrade(move |socket| client_task(socket, rx))
}

/// Per-client forwarding task: drains the aggregator's encoded-frame
/// broadcast and writes binary WS messages. On `Lagged` (slow client) the
/// skipped frames are dropped — every stream is either cadence-refreshed or
/// re-sent on change, so the client converges on the next frame.
async fn client_task(mut socket: WebSocket, mut rx: broadcast::Receiver<Arc<Vec<u8>>>) {
    info!("dashboard ws client connected");
    loop {
        tokio::select! {
            frame = rx.recv() => {
                match frame {
                    Ok(bytes) => {
                        if socket
                            .send(Message::Binary(bytes.as_ref().clone().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        debug!(skipped, "ws client lagged, frames dropped");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    // Client messages are ignored (dashboard is read-only,
                    // S-05); `None` / `Close` ends the task.
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        }
    }
    info!("dashboard ws client disconnected");
}
