//! The loop serving one upgraded WebSocket connection (MAIR-657, extracted from the Message module
//! by MAIR-1395): it forwards the signals queued for the connection as text frames, pings the client,
//! checks the token while the socket lives and closes it with the code of the cause. The contract
//! (close codes, limits) is the one of `docs/en/realtime-websocket.md`, shared by every stream.

use std::sync::Arc;
use std::time::Duration;

use actix_web::{web, HttpRequest, HttpResponse};
use actix_ws::{CloseCode, CloseReason, Message, MessageStream, ProtocolError, Session};
use mairie360_api_lib::jwt_manager::{get_jwt_from_request, get_timeout_from_jwt};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::registry::{Connection, HasRegistry};
use crate::supervision::{expiry, still_valid, time_left, PING_INTERVAL, REVALIDATE_INTERVAL};

/// Largest frame accepted from a client, in bytes (`1009` beyond). Clients send no data anyway.
pub const MAX_FRAME_SIZE: usize = 4 * 1024;
/// A connection that answered no ping for this long is closed with `1001`.
pub const PONG_TIMEOUT: Duration = Duration::from_secs(45);
/// Close code: the session expired, was revoked, or the account was removed.
pub const SESSION_ENDED: u16 = 4001;
/// Close code: the same user opened one connection too many, this oldest one is evicted.
pub const EVICTED: u16 = 4008;
/// A write to the client (signal, ping, pong, close frame) that is not accepted within this time ends
/// the connection with `1013`: a client that stops reading while its TCP connection stays open must
/// not suspend the supervision (expiry, revalidation, pong timeout) nor keep its registry slot.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Signals buffered per connection: beyond, the socket is closed with `1013`.
pub const SIGNAL_BUFFER: usize = 10;

/// Intervals of the supervision loop. The route uses [`Timings::default`]; tests shorten them.
#[derive(Debug, Clone, Copy)]
pub struct Timings {
    pub ping_interval: Duration,
    pub pong_timeout: Duration,
    pub revalidate_interval: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            ping_interval: PING_INTERVAL,
            pong_timeout: PONG_TIMEOUT,
            revalidate_interval: REVALIDATE_INTERVAL,
        }
    }
}

/// The token a connection was opened with, checked again while it lives.
pub struct Credentials {
    pub user_id: u64,
    pub jwt: String,
    /// Time left before the token's `exp`, `None` when it has no readable expiry.
    pub expires_in: Option<Duration>,
    pub api_state: Arc<mairie360_api_lib::state::AppState>,
}

/// Why the server ended a connection; each cause has its close code (contract of MAIR-656).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseCause {
    /// The client closed the connection or went away: `1000`.
    ClientLeft,
    /// The token expired, its session was revoked or its account removed: `4001`.
    SessionEnded,
    /// A 6th connection of the same user evicted this one: `4008`.
    Evicted,
    /// No pong for [`PONG_TIMEOUT`]: `1001`.
    PongTimeout,
    /// The client sent a data frame, which the channel does not accept: `1003`.
    DataFrame,
    /// The client sent a frame larger than [`MAX_FRAME_SIZE`]: `1009`.
    TooBig,
    /// The client broke the WebSocket protocol: `1002`.
    ProtocolError,
    /// The send buffer was full when a signal came, or the client took no frame for
    /// [`WRITE_TIMEOUT`]: `1013`, the client reconnects and catches up.
    Overloaded,
}

impl CloseCause {
    /// The close frame sent for this cause.
    pub fn reason(self) -> CloseReason {
        let (code, description) = match self {
            CloseCause::ClientLeft => (CloseCode::Normal, "bye"),
            CloseCause::SessionEnded => (CloseCode::Other(SESSION_ENDED), "session expired"),
            CloseCause::Evicted => (CloseCode::Other(EVICTED), "evicted"),
            CloseCause::PongTimeout => (CloseCode::Away, "pong timeout"),
            CloseCause::DataFrame => (CloseCode::Unsupported, "no data accepted"),
            CloseCause::TooBig => (CloseCode::Size, "frame too large"),
            CloseCause::ProtocolError => (CloseCode::Protocol, "protocol error"),
            CloseCause::Overloaded => (CloseCode::Again, "send buffer full"),
        };
        CloseReason {
            code,
            description: Some(description.to_string()),
        }
    }
}

/// How a bounded write ended.
enum Write {
    Done,
    /// The client is gone.
    Gone,
    /// The client did not take the frame within [`WRITE_TIMEOUT`].
    Stalled,
}

/// Awaits one write to the client for at most [`WRITE_TIMEOUT`].
async fn bounded<F>(write: F) -> Write
where
    F: std::future::Future<Output = Result<(), actix_ws::Closed>>,
{
    match tokio::time::timeout(WRITE_TIMEOUT, write).await {
        Ok(Ok(())) => Write::Done,
        Ok(Err(_)) => Write::Gone,
        Err(_) => Write::Stalled,
    }
}

/// Upgrades `req` to a WebSocket of `user_id` (whose token the JWT middleware already accepted),
/// registers the connection in `state` and serves it in the background with the production
/// [`Timings`]. The token is kept to be checked again while the socket lives.
///
/// # Errors
///
/// `400` when `req` is not a WebSocket handshake.
pub fn open<S: HasRegistry + ?Sized>(
    req: &HttpRequest,
    body: web::Payload,
    state: Arc<S>,
    api_state: Arc<mairie360_api_lib::state::AppState>,
    user_id: u64,
) -> Result<HttpResponse, actix_web::Error> {
    let jwt = get_jwt_from_request(req).unwrap_or_default();
    let expires_in = time_left(get_timeout_from_jwt(&jwt));
    let (response, session, messages) = actix_ws::handle(req, body)?;

    let (sender, signals) = mpsc::channel(SIGNAL_BUFFER);
    let connection = state.registry().register(user_id, sender);
    let credentials = Credentials {
        user_id,
        jwt,
        expires_in,
        api_state,
    };
    actix_web::rt::spawn(serve(
        state,
        connection,
        signals,
        session,
        messages,
        credentials,
        Timings::default(),
    ));
    Ok(response)
}

/// Runs one upgraded connection until it ends: forwards its signals as text frames, pings the
/// client, checks the token, then removes the connection from the registry and closes the socket
/// with the code of the cause, which it returns.
pub async fn serve<S: HasRegistry + ?Sized>(
    state: Arc<S>,
    connection: Connection,
    mut signals: mpsc::Receiver<Result<web::Bytes, String>>,
    mut session: Session,
    messages: MessageStream,
    credentials: Credentials,
    timings: Timings,
) -> CloseCause {
    let mut messages = messages.max_frame_size(MAX_FRAME_SIZE);
    let mut ping = tokio::time::interval(timings.ping_interval);
    let mut revalidate = tokio::time::interval(timings.revalidate_interval);
    // The first tick of an interval fires immediately, consume it.
    ping.tick().await;
    revalidate.tick().await;
    let expired = expiry(credentials.expires_in);
    tokio::pin!(expired);
    state
        .connection_alive(&credentials.api_state, credentials.user_id)
        .await;
    let mut last_pong = Instant::now();

    let cause = loop {
        tokio::select! {
            () = connection.close.notified() => {
                break if connection.overflowed.load(std::sync::atomic::Ordering::Acquire) {
                    CloseCause::Overloaded
                } else {
                    CloseCause::Evicted
                };
            }
            () = &mut expired => break CloseCause::SessionEnded,
            signal = signals.recv() => {
                // The registry keeps a sender as long as the connection is registered, and this
                // function holds one through `connection`: the channel cannot close here.
                let Some(Ok(frame)) = signal else { continue };
                let text = String::from_utf8_lossy(&frame).into_owned();
                match bounded(session.text(text)).await {
                    Write::Done => {}
                    Write::Gone => break CloseCause::ClientLeft,
                    Write::Stalled => break CloseCause::Overloaded,
                }
            }
            message = messages.recv() => match message {
                Some(Ok(Message::Ping(payload))) => {
                    match bounded(session.pong(&payload)).await {
                        Write::Done => {}
                        Write::Gone => break CloseCause::ClientLeft,
                        Write::Stalled => break CloseCause::Overloaded,
                    }
                }
                Some(Ok(Message::Pong(_))) => last_pong = Instant::now(),
                Some(Ok(Message::Nop)) => {}
                Some(Ok(Message::Text(_) | Message::Binary(_) | Message::Continuation(_))) => {
                    break CloseCause::DataFrame;
                }
                Some(Ok(Message::Close(_))) | None => break CloseCause::ClientLeft,
                Some(Err(ProtocolError::Overflow)) => break CloseCause::TooBig,
                Some(Err(_)) => break CloseCause::ProtocolError,
            },
            _ = ping.tick() => {
                if last_pong.elapsed() >= timings.pong_timeout {
                    break CloseCause::PongTimeout;
                }
                match bounded(session.ping(b"")).await {
                    Write::Done => {}
                    Write::Gone => break CloseCause::ClientLeft,
                    Write::Stalled => break CloseCause::Overloaded,
                }
                state
                    .connection_alive(&credentials.api_state, credentials.user_id)
                    .await;
            }
            _ = revalidate.tick() => {
                if !still_valid(&credentials.jwt, &credentials.api_state, credentials.user_id).await {
                    break CloseCause::SessionEnded;
                }
            }
        }
    };

    state
        .registry()
        .remove_connection(credentials.user_id, connection.id);
    tracing::debug!(user_id = credentials.user_id, cause = ?cause, "WebSocket closed");
    // The client may already be gone: closing a closed session is not an error worth reporting.
    // Bounded as well: a client that stopped reading would hold this task here.
    let _ = bounded(session.close(Some(cause.reason()))).await;
    cause
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_cause_has_the_close_code_of_the_contract() {
        let code = |cause: CloseCause| u16::from(cause.reason().code);
        assert_eq!(code(CloseCause::ClientLeft), 1000);
        assert_eq!(code(CloseCause::PongTimeout), 1001);
        assert_eq!(code(CloseCause::ProtocolError), 1002);
        assert_eq!(code(CloseCause::DataFrame), 1003);
        assert_eq!(code(CloseCause::TooBig), 1009);
        assert_eq!(code(CloseCause::Overloaded), 1013);
        assert_eq!(code(CloseCause::SessionEnded), SESSION_ENDED);
        assert_eq!(code(CloseCause::Evicted), EVICTED);
    }

    #[test]
    fn the_production_timings_are_the_documented_ones() {
        let timings = Timings::default();
        assert_eq!(timings.ping_interval, PING_INTERVAL);
        assert_eq!(timings.pong_timeout, PONG_TIMEOUT);
        assert_eq!(timings.revalidate_interval, REVALIDATE_INTERVAL);
    }

    /// The sample nonce of RFC 6455 section 1.3, a public constant (not a credential).
    const HANDSHAKE_NONCE: &str = "dGhlIHNhbXBsZSBub25jZQ==";

    /// A real [`Session`] whose response body nobody polls: what a client that stops reading looks
    /// like to the server. The returned response must stay alive, or the session reads as closed.
    async fn unread_session() -> (Session, HttpResponse) {
        use actix_web::FromRequest as _;
        let (req, mut raw) = actix_web::test::TestRequest::get()
            .insert_header(("connection", "upgrade"))
            .insert_header(("upgrade", "websocket"))
            .insert_header(("sec-websocket-version", "13"))
            .insert_header((actix_web::http::header::SEC_WEBSOCKET_KEY, HANDSHAKE_NONCE))
            .to_http_parts();
        let payload = web::Payload::from_request(&req, &mut raw)
            .await
            .expect("payload");
        let (response, session, _messages) = actix_ws::handle(&req, payload).expect("handshake");
        (session, response)
    }

    #[tokio::test(start_paused = true)]
    async fn a_write_that_completes_is_done_and_a_closed_session_is_gone() {
        assert!(matches!(bounded(async { Ok(()) }).await, Write::Done));
        assert!(matches!(
            bounded(async { Err(actix_ws::Closed) }).await,
            Write::Gone
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn a_write_the_client_never_takes_ends_stalled_after_the_deadline() {
        let started = Instant::now();
        assert!(matches!(
            bounded(std::future::pending::<Result<(), actix_ws::Closed>>()).await,
            Write::Stalled
        ));
        assert!(started.elapsed() >= WRITE_TIMEOUT);
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_stops_reading_stalls_the_writes_instead_of_blocking_them_forever() {
        let (mut session, _response) = unread_session().await;
        let started = Instant::now();
        let mut written = 0;
        let outcome = loop {
            match bounded(session.text("signal")).await {
                Write::Done => written += 1,
                other => break other,
            }
            assert!(written < 10_000, "the write never stalled");
        };
        assert!(matches!(outcome, Write::Stalled), "the body is never read");
        assert!(written > 0, "the first frames fit in the channel");
        assert!(started.elapsed() >= WRITE_TIMEOUT);
    }
}
