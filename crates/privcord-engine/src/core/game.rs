//! Linked play: binary game channels to one peer, inside the link that is
//! already up and authenticated.
//!
//! The chat link carries the negotiation (`game_caps`, then a renegotiation
//! of the same WebRTC connection); the game bytes themselves travel on the
//! two binary channels the adapter creates, sealed with keys derived from
//! this peer's PQ session (`privcord_crypto::game_channel`). Nothing here
//! touches chat state: a game that fails only fails the game.

use super::{Core, Peer};
use crate::{
    api::{EngineEvent, GameFailReason, GameOpenAction},
    error::ErrorCode,
};
use privcord_crypto::{
    game_channel::{GameChannelKind, GameReceiver, GameSender, FRAME_OVERHEAD},
    secure_channel::ChannelError,
};
use privcord_domain::{
    limits::{GAME_CRYPTO_V1, MAX_GAME_FRAME_BYTES, PROTOCOL_VERSION},
    link_policy::is_initiator,
    UserId,
};
use serde_json::{json, Value};

/// How long the game channels may take to open once both sides agreed.
const GAME_OPEN_TIMEOUT_MS: i64 = 15_000;
/// Unreliable frames that fail to decrypt within the window before the game
/// link is declared out of step (a peer with the wrong keys, or garbling us).
const GAME_UNREL_BAD_LIMIT: u32 = 100;
const GAME_UNREL_BAD_WINDOW_MS: i64 = 10_000;

/// Most game frames one peer may deliver per second. A friend that floods past it cannot starve chat: surplus
/// unreliable frames are dropped before decrypting, and a reliable flood fails the game link.
const GAME_FRAMES_PER_SEC: u32 = 4_000;

/// One peer's game-channel state: cipher halves for both channels, whether
/// each channel has reported open, and where negotiation stands.
pub(super) struct GameLink {
    rel_send: GameSender,
    rel_recv: GameReceiver,
    unrel_send: GameSender,
    unrel_recv: GameReceiver,
    state: GameState,
    rel_open: bool,
    unrel_open: bool,
    /// The initiator has sent its renegotiation offer.
    roffer_sent: bool,
    /// When opening began (by the clock), for the timeout sweep.
    opened_at: i64,
    unrel_bad: u32,
    unrel_bad_since: i64,
    /// Inbound frames counted in the current one-second window.
    rate_count: u32,
    rate_since: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GameState {
    /// Keyed (PQ is up) but linked play not asked for yet.
    Idle,
    /// Asked for; waiting for caps, the renegotiation, or the channels.
    Opening,
    /// Both channels open and keyed.
    Ready,
}

impl GameLink {
    fn from_keys(
        keys: &privcord_crypto::game_channel::GameKeys,
        state: GameState,
        opened_at: i64,
    ) -> Self {
        Self {
            rel_send: GameSender::new(*keys.reliable_send, GameChannelKind::Reliable),
            rel_recv: GameReceiver::new(*keys.reliable_recv, GameChannelKind::Reliable),
            unrel_send: GameSender::new(*keys.unreliable_send, GameChannelKind::Unreliable),
            unrel_recv: GameReceiver::new(*keys.unreliable_recv, GameChannelKind::Unreliable),
            state,
            rel_open: false,
            unrel_open: false,
            roffer_sent: false,
            opened_at,
            unrel_bad: 0,
            unrel_bad_since: 0,
            rate_count: 0,
            rate_since: 0,
        }
    }

    fn active(&self) -> bool {
        matches!(self.state, GameState::Opening | GameState::Ready)
    }
}

impl Core {
    /// Are we the side that creates the game channels on renegotiation?
    /// The same rule as for the first offer: the lower address offers.
    fn game_initiator(&self, peer: &UserId) -> bool {
        match self.as_me(peer) {
            Some(own) => is_initiator(own.as_str(), peer.as_str()),
            None => false,
        }
    }

    /// Ask for linked play with a peer. Records the wish (it stands across
    /// relinks until `close_game` or a failure) and says what the platform
    /// must do now. The channels themselves are created by the adapter on
    /// the live connection; this only drives the negotiation.
    pub fn open_game(&mut self, peer: &UserId) -> Result<GameOpenAction, ErrorCode> {
        self.require_live()?;
        if self.is_own_person(peer) {
            // Our other devices carry sync and files, not games.
            return Err(ErrorCode::NoRoute);
        }
        if self.keys_of_address(peer).is_none() {
            return Err(ErrorCode::UnknownContact);
        }
        if !self.ports.transport.signal_available() {
            // Renegotiation needs a way to send the new description; a
            // manual six-word link has none.
            return Err(ErrorCode::NoSignaling);
        }
        let now = self.now();
        let p = self.peers.entry(peer.clone()).or_insert_with(Peer::offline);
        p.game_wanted = true;
        if let Some(g) = p.game.as_mut() {
            if g.state == GameState::Ready {
                return Ok(GameOpenAction::AlreadyReady);
            }
            if g.state == GameState::Idle {
                g.state = GameState::Opening;
                g.opened_at = now;
            }
        }
        // We offer only when everything the offer needs is in place; the
        // rest arrives as events (`GameCaps`, `GameRenegotiationRequested`)
        // while the wish stands.
        let initiator = self.game_initiator(peer);
        let ready_to_offer = initiator && self.game_ready_to_offer(peer);
        if ready_to_offer {
            Ok(GameOpenAction::OfferRenegotiation)
        } else {
            Ok(GameOpenAction::WaitForPeer)
        }
    }

    /// Stop wanting linked play with a peer. The platform closes the game
    /// channels when it hears `GameClosed`.
    pub fn close_game(&mut self, peer: &UserId) {
        let was_active = match self.peers.get_mut(peer) {
            Some(p) => {
                let active = p.game.as_ref().is_some_and(GameLink::active);
                p.game_wanted = false;
                if let Some(g) = p.game.as_mut() {
                    g.state = GameState::Idle;
                    g.rel_recv.allow_resync();
                    g.rel_open = false;
                    g.unrel_open = false;
                    g.roffer_sent = false;
                }
                active
            }
            None => false,
        };
        if was_active {
            self.hub
                .publish(EngineEvent::GameClosed { peer: peer.clone() });
        }
    }

    /// Send one game frame. `reliable` picks the ordered channel.
    pub fn send_game(
        &mut self,
        peer: &UserId,
        reliable: bool,
        plaintext: &[u8],
    ) -> Result<(), ErrorCode> {
        // The receiver drops sealed frames over the cap, so the counter and tag count against it too.
        if plaintext.len() > MAX_GAME_FRAME_BYTES - FRAME_OVERHEAD {
            return Err(ErrorCode::MessageTooLong);
        }
        // Encrypt in a scope of its own, so a failure can be handled (as a
        // failed game link) once the peer borrow has ended.
        enum Sealed {
            Frame(Vec<u8>),
            Exhausted,
            Crypto,
        }
        let sealed = {
            let Some(p) = self.peers.get_mut(peer) else {
                return Err(ErrorCode::NoRoute);
            };
            let Some(g) = p.game.as_mut() else {
                return Err(ErrorCode::NoRoute);
            };
            if g.state != GameState::Ready {
                return Err(ErrorCode::NoRoute);
            }
            let sender = if reliable {
                &mut g.rel_send
            } else {
                &mut g.unrel_send
            };
            match sender.encrypt(plaintext) {
                Ok(f) => Sealed::Frame(f),
                Err(ChannelError::Exhausted) => Sealed::Exhausted,
                Err(_) => Sealed::Crypto,
            }
        };
        let frame = match sealed {
            Sealed::Frame(f) => f,
            Sealed::Exhausted => {
                self.fail_game(peer, GameFailReason::Exhausted);
                return Err(ErrorCode::Busy);
            }
            Sealed::Crypto => return Err(ErrorCode::Crypto),
        };
        if self
            .ports
            .transport
            .send_binary(peer, &frame, reliable)
            .is_err()
        {
            self.fail_game(peer, GameFailReason::NotConnected);
            return Err(ErrorCode::NoRoute);
        }
        Ok(())
    }

    /// One binary frame arrived from the adapter. Decrypted frames are
    /// published as `GameBytes`; anything else is dropped, and a link that
    /// only produces undecryptable reliable frames is failed (the game
    /// only — chat is untouched).
    pub fn game_bytes_received(&mut self, peer: &UserId, reliable: bool, frame: &[u8]) {
        if self.shut_down || frame.len() > MAX_GAME_FRAME_BYTES || !self.known_address(peer) {
            return;
        }
        let now = self.now();
        // Decrypt in a scope of its own, then handle failure once the peer
        // borrow has ended.
        enum Opened {
            Plain(Vec<u8>),
            /// Reasons a reliable failure fails the game link.
            FailReliable(GameFailReason),
            /// Unreliable failures are counted; this says the limit was hit.
            BadUnreliable(bool),
            /// More frames than `GAME_FRAMES_PER_SEC` this second.
            Flooded,
        }
        let opened = 'open: {
            let Some(p) = self.peers.get_mut(peer) else {
                return;
            };
            let Some(g) = p.game.as_mut() else {
                return;
            };
            if !g.active() {
                return;
            }
            // A clock set back must not freeze the window (and drop every frame until it catches up).
            if now < g.rate_since || now - g.rate_since >= 1_000 {
                g.rate_since = now;
                g.rate_count = 0;
            }
            g.rate_count = g.rate_count.saturating_add(1);
            if g.rate_count > GAME_FRAMES_PER_SEC {
                break 'open Opened::Flooded;
            }
            let receiver = if reliable {
                &mut g.rel_recv
            } else {
                &mut g.unrel_recv
            };
            match receiver.decrypt(frame) {
                Ok(v) => Opened::Plain(v),
                Err(e) => {
                    if reliable {
                        // In-order delivery cannot produce a gap or a replay:
                        // wrong keys or a misrouted channel. Out of step.
                        Opened::FailReliable(if e == ChannelError::Exhausted {
                            GameFailReason::Exhausted
                        } else {
                            GameFailReason::CryptoMismatch
                        })
                    } else {
                        if now - g.unrel_bad_since > GAME_UNREL_BAD_WINDOW_MS {
                            g.unrel_bad = 0;
                            g.unrel_bad_since = now;
                        }
                        g.unrel_bad += 1;
                        Opened::BadUnreliable(g.unrel_bad > GAME_UNREL_BAD_LIMIT)
                    }
                }
            }
        };
        let plain = match opened {
            Opened::Plain(v) => v,
            Opened::Flooded => {
                if reliable {
                    // Reliable frames cannot be skipped without breaking the counters: end this game session.
                    self.fail_game(peer, GameFailReason::CryptoMismatch);
                }
                return;
            }
            Opened::FailReliable(reason) => {
                self.fail_game(peer, reason);
                return;
            }
            Opened::BadUnreliable(over) => {
                if over {
                    self.fail_game(peer, GameFailReason::CryptoMismatch);
                }
                return;
            }
        };
        // A frame that opened is proof of life for the bad-frame counters.
        if let Some(g) = self.peers.get_mut(peer).and_then(|p| p.game.as_mut()) {
            g.unrel_bad = 0;
            g.unrel_bad_since = now;
        }
        let delivered = self.hub.deliver(EngineEvent::GameBytes {
            peer: peer.clone(),
            reliable,
            bytes: plain,
        });
        if reliable && !delivered {
            // The reader's queue dropped an in-order frame: the game would carry on with a hole in its reliable
            // stream. End this game session instead (its keys already moved past the frame, so a reopen is clean).
            self.fail_game(peer, GameFailReason::CryptoMismatch);
        }
    }

    /// The adapter reports one of the peer's game channels open. When both
    /// are open the game link is ready.
    pub fn game_channel_open(&mut self, peer: &UserId, reliable: bool) {
        let now = self.now();
        let both = match self.peers.get_mut(peer) {
            Some(p) => {
                if let Some(g) = p.game.as_mut() {
                    if reliable {
                        g.rel_open = true;
                    } else {
                        g.unrel_open = true;
                    }
                    if g.state == GameState::Idle && p.game_wanted {
                        g.state = GameState::Opening;
                        g.opened_at = now;
                    }
                    g.rel_open && g.unrel_open
                } else {
                    false
                }
            }
            None => false,
        };
        if both {
            let became_ready = match self.peers.get_mut(peer).and_then(|p| p.game.as_mut()) {
                // Only an opening that is still wanted becomes ready: channel reports that arrive late, after
                // `close_game` or a failure, must not bring back a game nobody asked for.
                Some(g) if g.state == GameState::Opening => {
                    g.state = GameState::Ready;
                    g.opened_at = 0;
                    true
                }
                _ => false,
            };
            if became_ready {
                self.hub
                    .publish(EngineEvent::GameReady { peer: peer.clone() });
            }
        }
    }

    /// The adapter reports one of the peer's game channels closed. Either
    /// channel closing takes the whole game link down; chat carries on.
    pub fn game_channel_closed(&mut self, peer: &UserId, _reliable: bool) {
        let was_active = match self.peers.get_mut(peer) {
            Some(p) => {
                let active = p.game.as_ref().is_some_and(GameLink::active);
                if active {
                    // The game ended under a live link (the friend closed it, or the adapter took the channels down):
                    // the wish goes too, or the next relink would renegotiate a game nobody asked to play again.
                    p.game_wanted = false;
                }
                if let Some(g) = p.game.as_mut() {
                    g.rel_open = false;
                    g.unrel_open = false;
                    g.state = GameState::Idle;
                    g.rel_recv.allow_resync();
                    g.roffer_sent = false;
                }
                active
            }
            None => false,
        };
        if was_active {
            self.hub
                .publish(EngineEvent::GameClosed { peer: peer.clone() });
        }
    }

    /// The link became ready (PQ done): key the game channels for this
    /// session, tell the peer we support linked play, and honour a standing
    /// wish to play. Called from `pq_progress`.
    pub(super) fn game_established(&mut self, peer: &UserId) {
        if self.is_own_person(peer) {
            return;
        }
        // Keyed already for this session (pq_progress can be revisited while
        // the handshake settles): re-keying would reset the counters under a
        // live game link.
        if self.peers.get(peer).is_some_and(|p| p.game.is_some()) {
            return;
        }
        let keys = self
            .peers
            .get(peer)
            .and_then(|p| p.pq.as_ref())
            .and_then(|c| c.game_keys());
        let Some(keys) = keys else {
            return;
        };
        let now = self.now();
        match self.peers.get_mut(peer) {
            Some(p) => {
                let state = if p.game_wanted {
                    GameState::Opening
                } else {
                    GameState::Idle
                };
                p.game = Some(GameLink::from_keys(&keys, state, now));
            }
            None => return,
        }
        // Announce support inside the authenticated channel. Peers that do
        // not know this kind ignore it (dispatch drops unknown kinds).
        let frame = json!({ "v": PROTOCOL_VERSION, "kind": "game_caps", "crypto": GAME_CRYPTO_V1 });
        self.send_secure(peer, &frame);
    }

    /// The chat link went down or failed: the game session's keys go with
    /// it. Capability and the wish to play survive for the next link.
    pub(super) fn game_link_down(&mut self, peer: &UserId) {
        let was_active = match self.peers.get_mut(peer) {
            Some(p) => {
                let active = p.game.as_ref().is_some_and(GameLink::active);
                p.game = None;
                p.roffer_out = None;
                p.roffer_in = None;
                active
            }
            None => false,
        };
        if was_active {
            self.hub
                .publish(EngineEvent::GameClosed { peer: peer.clone() });
        }
    }

    /// Timeout sweep, called from `tick`: an opening that never completes
    /// (no caps, no answer, no channels) fails the game, not the link.
    pub(super) fn game_timeouts(&mut self) {
        let now = self.now();
        let mut failed = Vec::new();
        for (peer, p) in self.peers.iter() {
            if p.ready() && p.game_wanted {
                if let Some(g) = &p.game {
                    if g.state == GameState::Opening
                        && g.opened_at > 0
                        && now - g.opened_at > GAME_OPEN_TIMEOUT_MS
                    {
                        failed.push(peer.clone());
                    }
                }
            }
        }
        for peer in failed {
            self.fail_game(&peer, GameFailReason::ChannelsTimeout);
        }
    }

    /// A `game_caps` frame arrived (inside the PQ channel, so it is the
    /// authenticated peer speaking). Record it, tell the platform, and if
    /// linked play is wanted and ours is the offer to send, ask for it.
    pub(super) fn on_game_caps(&mut self, peer: &UserId, frame: &Value) {
        if frame.get("v").and_then(Value::as_u64) != Some(PROTOCOL_VERSION) {
            return;
        }
        let Some(crypto) = frame.get("crypto").and_then(Value::as_str) else {
            return;
        };
        if crypto != GAME_CRYPTO_V1 {
            return;
        }
        let first = match self.peers.get_mut(peer) {
            Some(p) => {
                let first = p.game_caps.is_none();
                p.game_caps = Some(crypto.to_owned());
                first
            }
            None => return,
        };
        if first {
            self.hub
                .publish(EngineEvent::GameCaps { peer: peer.clone() });
        }
        self.maybe_request_renegotiation(peer);
    }

    /// A renegotiation offer arrived and passed the signaling gates: the
    /// peer wants linked play on this link. Record the wish and mark opening.
    pub(super) fn game_roffer_received(&mut self, peer: &UserId) {
        let now = self.now();
        if let Some(p) = self.peers.get_mut(peer) {
            p.game_wanted = true;
            if let Some(g) = p.game.as_mut() {
                if g.state == GameState::Idle {
                    g.state = GameState::Opening;
                    g.opened_at = now;
                }
            }
        }
    }

    /// The offer side sent its renegotiation offer.
    pub(super) fn game_roffer_sent(&mut self, peer: &UserId) {
        if let Some(g) = self.peers.get_mut(peer).and_then(|p| p.game.as_mut()) {
            g.roffer_sent = true;
        }
    }

    fn game_ready_to_offer(&self, peer: &UserId) -> bool {
        let Some(p) = self.peers.get(peer) else {
            return false;
        };
        let offered = p.game.as_ref().is_some_and(|g| g.roffer_sent);
        p.ready() && p.game_caps.is_some() && p.game.is_some() && !offered
    }

    /// If linked play is wanted, negotiated and ours to offer, ask the
    /// platform to create the channels and offer.
    fn maybe_request_renegotiation(&mut self, peer: &UserId) {
        if self.game_initiator(peer) && self.game_ready_to_offer(peer) {
            let wanted = self.peers.get(peer).is_some_and(|p| p.game_wanted);
            if wanted {
                self.hub
                    .publish(EngineEvent::GameRenegotiationRequested { peer: peer.clone() });
            }
        }
    }

    fn fail_game(&mut self, peer: &UserId, reason: GameFailReason) {
        self.diag(
            "link",
            "game link failed",
            &format!("{peer} reason={}", reason.code()),
        );
        if let Some(p) = self.peers.get_mut(peer) {
            p.game_wanted = false;
            p.roffer_out = None;
            if let Some(g) = p.game.as_mut() {
                g.state = GameState::Idle;
                g.rel_recv.allow_resync();
                g.rel_open = false;
                g.unrel_open = false;
                g.roffer_sent = false;
            }
        }
        self.hub.publish(EngineEvent::GameFailed {
            peer: peer.clone(),
            reason,
        });
    }
}
