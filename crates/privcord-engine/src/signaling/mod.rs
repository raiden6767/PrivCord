//! The signaling client without its sockets (`mux.rs`, one connection per relay): connection state, backoff,
//! subscriptions, put acknowledgements and timeouts, de-duplication across several relays, and the rules for which messages
//! become blobs. (The older single-mailbox clients, `hub`, `relay` and `nostr`, were removed: no app used them.)
//!
//! Nothing here opens a socket or reads a clock. An adapter owns the WebSockets: it tells a client what happened
//! (`opened`, `message`, `closed`, `tick`) and carries out the [`Action`]s that come back (connect, send, close). That
//! leaves the platform only the part that has to be platform code.

pub mod mux;

use privcord_domain::blob::SealedBlob;
pub use privcord_domain::signaling::SignalingStatus;

/// Something the adapter must do with a socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Open a WebSocket to `url` (and report `opened`, `message`, `closed`).
    Connect {
        url: String,
    },
    Send {
        url: String,
        text: String,
    },
    Close {
        url: String,
    },
    /// Send a WebSocket ping (any answer, a pong included, counts as the link being alive).
    Ping {
        url: String,
    },
}

/// One blob to publish.
#[derive(Debug, Clone, Copy)]
pub struct PutRequest<'a> {
    pub mailbox: &'a str,
    pub blob: &'a SealedBlob,
    pub kind: privcord_domain::signaling::PutKind,
    pub ttl_sec: u32,
    /// The id the relay answers with, and the one the result event carries.
    pub put_id: &'a str,
}

/// How long the relay has to answer a put.
pub const PUT_TIMEOUT_MS: i64 = 8_000;
