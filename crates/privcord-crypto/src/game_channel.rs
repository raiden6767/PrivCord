//! Binary game-data channels inside an established link (linked play).
//!
//! Directional keys are derived from the peer session's post-quantum root
//! (see `pq_channel::PqChannel::game_keys`), so a game frame is bound to the
//! authenticated contact and session it travels with, exactly like a chat
//! frame. Unlike chat, game frames are raw bytes: `[counter u64 LE][ciphertext]`
//! with AES-256-GCM, one counter space per channel per direction, and no
//! length padding (snapshot sizes are bandwidth-critical).
//!
//! The reliable channel arrives in order, so its receiver is strict. The
//! unreliable channel may lose, duplicate and reorder frames, so its
//! receiver keeps a 1024-frame sliding window: a frame is accepted only if
//! it decrypts *and* is neither a replay nor older than the window, and the
//! window moves only for frames that genuinely decrypted — a forged
//! far-future frame cannot push legitimate frames out of the window.

use crate::{
    aead,
    secure_channel::{frame_iv, ChannelError},
};
use zeroize::Zeroizing;

const MAX_COUNTER: u64 = 1 << 48;
/// Bytes a sealed frame adds to its plaintext: the counter prefix and the AEAD tag.
pub const FRAME_OVERHEAD: usize = 8 + 16;
/// Frames the unreliable receiver remembers behind the newest accepted one.
const WINDOW: u64 = 1024;
const WINDOW_WORDS: usize = (WINDOW / 64) as usize;

/// Which game channel a frame belongs to. The channels use different keys
/// and different AAD, so a frame can never be replayed across them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameChannelKind {
    Reliable,
    Unreliable,
}

impl GameChannelKind {
    fn aad(self, n: u64) -> Vec<u8> {
        let name: &[u8] = match self {
            GameChannelKind::Reliable => b"game-rel",
            GameChannelKind::Unreliable => b"game-unrel",
        };
        let mut aad = Vec::with_capacity(name.len() + 1 + 20);
        aad.extend_from_slice(name);
        aad.push(b'|');
        aad.extend_from_slice(n.to_string().as_bytes());
        aad
    }
}

/// The four directional keys of one peer's game channels, from this side:
/// to send on each channel and to receive on it. Derived by `PqChannel`.
#[derive(Clone)]
pub struct GameKeys {
    pub reliable_send: Zeroizing<[u8; 32]>,
    pub reliable_recv: Zeroizing<[u8; 32]>,
    pub unreliable_send: Zeroizing<[u8; 32]>,
    pub unreliable_recv: Zeroizing<[u8; 32]>,
}

impl std::fmt::Debug for GameKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GameKeys(..)")
    }
}

/// The sending half of one channel: a key and the next counter.
/// (The `Debug` impls in this module never print key material.)
pub struct GameSender {
    key: Zeroizing<[u8; 32]>,
    counter: u64,
    kind: GameChannelKind,
}

impl std::fmt::Debug for GameSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GameSender")
            .field("counter", &self.counter)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for GameReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GameReceiver")
            .field("highest", &self.highest)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl GameSender {
    pub fn new(key: [u8; 32], kind: GameChannelKind) -> Self {
        Self {
            key: Zeroizing::new(key),
            counter: 0,
            kind,
        }
    }

    /// Seal one frame: counter prefix plus ciphertext and tag.
    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, ChannelError> {
        if self.counter >= MAX_COUNTER {
            return Err(ChannelError::Exhausted);
        }
        let n = self.counter;
        self.counter += 1;
        let ct = aead::encrypt(&*self.key, &frame_iv(n), plaintext, &self.kind.aad(n))?;
        let mut frame = Vec::with_capacity(8 + ct.len());
        frame.extend_from_slice(&n.to_le_bytes());
        frame.extend_from_slice(&ct);
        Ok(frame)
    }

    /// The counter the next frame will carry.
    pub fn next_counter(&self) -> u64 {
        self.counter
    }
}

/// The receiving half of one channel.
pub struct GameReceiver {
    key: Zeroizing<[u8; 32]>,
    kind: GameChannelKind,
    /// Newest counter accepted so far; `None` until the first frame.
    highest: Option<u64>,
    /// Strict channel only: the next frame may jump forward (frames were lost with a closed channel). Cleared by the
    /// next frame that opens. Counters are never reset, so no nonce is reused and a replay is still refused.
    resync: bool,
    /// For the unreliable channel: bit `o` (word `o / 64`, bit `o % 64`) is
    /// set when counter `highest - o` was accepted. Unused when strict.
    seen: [u64; WINDOW_WORDS],
}

impl GameReceiver {
    pub fn new(key: [u8; 32], kind: GameChannelKind) -> Self {
        Self {
            key: Zeroizing::new(key),
            kind,
            highest: None,
            resync: false,
            seen: [0; WINDOW_WORDS],
        }
    }

    /// The channel was closed and will be reopened: frames sent just before it closed may never have arrived, so the
    /// next reliable frame may skip ahead (but never back) instead of failing the link as out of step.
    pub fn allow_resync(&mut self) {
        self.resync = true;
    }

    /// Newest counter accepted so far.
    pub fn highest(&self) -> Option<u64> {
        self.highest
    }

    /// Open one frame. On any error the receiver's state is unchanged.
    pub fn decrypt(&mut self, frame: &[u8]) -> Result<Vec<u8>, ChannelError> {
        // Counter (8 bytes) plus at least the AEAD tag.
        if frame.len() < FRAME_OVERHEAD {
            return Err(ChannelError::Decrypt);
        }
        let head = frame.get(..8).ok_or(ChannelError::Decrypt)?;
        let ct = frame.get(8..).ok_or(ChannelError::Decrypt)?;
        let n = u64::from_le_bytes(head.try_into().map_err(|_| ChannelError::Decrypt)?);
        match self.kind {
            GameChannelKind::Reliable => self.decrypt_strict(n, ct),
            GameChannelKind::Unreliable => self.decrypt_windowed(n, ct),
        }
    }

    /// In-order delivery: only the next counter is accepted. A duplicated
    /// or skipped counter means the sides are out of step.
    fn decrypt_strict(&mut self, n: u64, ct: &[u8]) -> Result<Vec<u8>, ChannelError> {
        // The first frame is counter 0; after that each is the next one. After a reopen (`resync`) it may skip ahead.
        let expected = self.highest.map_or(0, |h| h.saturating_add(1));
        if n != expected && !(self.resync && n > expected) {
            return Err(ChannelError::Replay);
        }
        let plain = self.open(n, ct)?;
        self.highest = Some(n);
        self.resync = false;
        Ok(plain)
    }

    /// Lossy, reordering delivery within a sliding window (see module docs).
    fn decrypt_windowed(&mut self, n: u64, ct: &[u8]) -> Result<Vec<u8>, ChannelError> {
        if let Some(h) = self.highest {
            if n <= h {
                let behind = h - n;
                if behind >= WINDOW || self.bit(behind) {
                    return Err(ChannelError::Replay);
                }
            }
        }
        let plain = self.open(n, ct)?;
        self.accept(n);
        Ok(plain)
    }

    fn open(&self, n: u64, ct: &[u8]) -> Result<Vec<u8>, ChannelError> {
        aead::decrypt(&*self.key, &frame_iv(n), ct, &self.kind.aad(n))
            .map_err(|_| ChannelError::Decrypt)
    }

    fn bit(&self, behind: u64) -> bool {
        let word = (behind / 64) as usize;
        let bit = (behind % 64) as u32;
        self.seen.get(word).is_some_and(|w| (w >> bit) & 1 == 1)
    }

    fn set_bit(&mut self, behind: u64) {
        let word = (behind / 64) as usize;
        let bit = (behind % 64) as u32;
        if let Some(w) = self.seen.get_mut(word) {
            *w |= 1u64 << bit;
        }
    }

    /// Record a genuinely decrypted counter, advancing the window if needed.
    fn accept(&mut self, n: u64) {
        match self.highest {
            None => {
                self.highest = Some(n);
                self.seen = [0; WINDOW_WORDS];
                self.set_bit(0);
            }
            Some(h) if n > h => {
                let shift = n - h;
                if shift >= WINDOW {
                    self.seen = [0; WINDOW_WORDS];
                } else {
                    // Every remembered frame is now that much older.
                    let mut moved = [0u64; WINDOW_WORDS];
                    for behind in 0..(WINDOW - shift) {
                        if self.bit(behind) {
                            let word = ((behind + shift) / 64) as usize;
                            let bit = ((behind + shift) % 64) as u32;
                            if let Some(w) = moved.get_mut(word) {
                                *w |= 1u64 << bit;
                            }
                        }
                    }
                    self.seen = moved;
                }
                self.highest = Some(n);
                self.set_bit(0);
            }
            Some(h) => {
                // `n <= h` here, and the caller checked it is within the window.
                self.set_bit(h - n);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
    use super::*;

    fn key(seed: u8) -> [u8; 32] {
        [seed; 32]
    }

    fn pair(kind: GameChannelKind) -> (GameSender, GameReceiver) {
        (
            GameSender::new(key(7), kind),
            GameReceiver::new(key(7), kind),
        )
    }

    #[test]
    fn the_first_reliable_frame_must_be_counter_zero() {
        let (mut tx, mut rx) = pair(GameChannelKind::Reliable);
        let _lost = tx.encrypt(b"zero").unwrap();
        let second = tx.encrypt(b"one").unwrap();
        assert_eq!(rx.decrypt(&second), Err(ChannelError::Replay));
    }

    #[test]
    fn after_a_reopen_the_reliable_receiver_may_skip_ahead_once_but_never_back() {
        let (mut tx, mut rx) = pair(GameChannelKind::Reliable);
        let first = tx.encrypt(b"a").unwrap();
        assert!(rx.decrypt(&first).is_ok());
        let _lost = tx.encrypt(b"b").unwrap();
        let after = tx.encrypt(b"c").unwrap();
        let later = tx.encrypt(b"d").unwrap();
        // Without a reopen a gap is refused.
        assert_eq!(rx.decrypt(&after), Err(ChannelError::Replay));
        rx.allow_resync();
        assert_eq!(rx.decrypt(&after).unwrap(), b"c");
        // The allowance is used up: the next gap is refused again, and an old frame never comes back.
        let skipped = tx.encrypt(b"e").unwrap();
        let next = tx.encrypt(b"f").unwrap();
        assert_eq!(rx.decrypt(&next), Err(ChannelError::Replay));
        assert_eq!(rx.decrypt(&first), Err(ChannelError::Replay));
        assert!(rx.decrypt(&later).is_ok());
        assert!(rx.decrypt(&skipped).is_ok());
    }

    #[test]
    fn a_resync_allowance_does_not_let_a_replay_back_in() {
        let (mut tx, mut rx) = pair(GameChannelKind::Reliable);
        let a = tx.encrypt(b"a").unwrap();
        let b = tx.encrypt(b"b").unwrap();
        assert!(rx.decrypt(&a).is_ok());
        assert!(rx.decrypt(&b).is_ok());
        rx.allow_resync();
        assert_eq!(rx.decrypt(&a), Err(ChannelError::Replay));
        assert_eq!(rx.decrypt(&b), Err(ChannelError::Replay));
    }

    #[test]
    fn reliable_frames_flow_in_order_and_replays_are_refused() {
        let (mut tx, mut rx) = pair(GameChannelKind::Reliable);
        for i in 0..5u8 {
            let frame = tx.encrypt(&[i]).unwrap();
            assert_eq!(rx.decrypt(&frame).unwrap(), vec![i]);
        }
        // A replay of the last frame, and a gap, are both refused — and the
        // receiver is unmoved, so the next genuine frame still opens.
        let f5 = tx.encrypt(&[5]).unwrap();
        let f6 = tx.encrypt(&[6]).unwrap();
        assert_eq!(rx.decrypt(&f6), Err(ChannelError::Replay));
        assert_eq!(rx.decrypt(&f5).unwrap(), vec![5]);
        assert_eq!(rx.decrypt(&f5), Err(ChannelError::Replay));
        assert_eq!(rx.decrypt(&f6).unwrap(), vec![6]);
    }

    #[test]
    fn unreliable_frames_may_arrive_out_of_order_within_the_window() {
        let (mut tx, mut rx) = pair(GameChannelKind::Unreliable);
        let frames: Vec<Vec<u8>> = (0..5u8).map(|i| tx.encrypt(&[i]).unwrap()).collect();
        for i in [0usize, 2, 1, 4, 3] {
            assert_eq!(rx.decrypt(&frames[i]).unwrap(), vec![i as u8]);
        }
        // Duplicates are refused, whenever they show up.
        assert_eq!(rx.decrypt(&frames[2]), Err(ChannelError::Replay));
        assert_eq!(rx.decrypt(&frames[4]), Err(ChannelError::Replay));
        assert_eq!(rx.highest(), Some(4));
    }

    #[test]
    fn a_forged_future_frame_does_not_move_the_window() {
        let (mut tx, mut rx) = pair(GameChannelKind::Unreliable);
        let f0 = tx.encrypt(&[0]).unwrap();
        assert_eq!(rx.decrypt(&f0).unwrap(), vec![0]);
        // A forged frame claiming counter 5000 (right length, wrong bytes).
        let mut forged = 5000u64.to_le_bytes().to_vec();
        forged.extend_from_slice(&[9u8; 20]);
        assert_eq!(rx.decrypt(&forged), Err(ChannelError::Decrypt));
        assert_eq!(rx.highest(), Some(0), "window unmoved by the forgery");
        // The next genuine frame still opens.
        let f1 = tx.encrypt(&[1]).unwrap();
        assert_eq!(rx.decrypt(&f1).unwrap(), vec![1]);
    }

    #[test]
    fn frames_older_than_the_window_are_refused_even_when_genuine() {
        let (mut tx, mut rx) = pair(GameChannelKind::Unreliable);
        let first = tx.encrypt(&[0]).unwrap();
        assert_eq!(rx.decrypt(&first).unwrap(), vec![0]);
        // Advance the sender far past the window; deliver only the newest.
        let mut last = Vec::new();
        for _ in 1..(WINDOW + 5) {
            last = tx.encrypt(&[1]).unwrap();
        }
        assert_eq!(rx.decrypt(&last).unwrap(), vec![1]);
        assert_eq!(rx.decrypt(&first), Err(ChannelError::Replay));
    }

    #[test]
    fn channels_cannot_be_confused_and_counters_cannot_be_tampered() {
        // Same key material, different channel: AAD separates them.
        let mut tx_rel = GameSender::new(key(3), GameChannelKind::Reliable);
        let mut rx_unrel = GameReceiver::new(key(3), GameChannelKind::Unreliable);
        let frame = tx_rel.encrypt(b"snap").unwrap();
        assert_eq!(rx_unrel.decrypt(&frame), Err(ChannelError::Decrypt));

        // Flipping a counter byte changes IV and AAD: refused.
        let (mut tx, mut rx) = pair(GameChannelKind::Unreliable);
        let mut frame = tx.encrypt(b"input").unwrap();
        frame[0] ^= 1;
        assert_eq!(rx.decrypt(&frame), Err(ChannelError::Decrypt));

        // A receiver with another peer's key refuses everything.
        let (mut tx2, _) = pair(GameChannelKind::Unreliable);
        let mut stranger = GameReceiver::new(key(9), GameChannelKind::Unreliable);
        let frame = tx2.encrypt(b"x").unwrap();
        assert_eq!(stranger.decrypt(&frame), Err(ChannelError::Decrypt));
    }

    #[test]
    fn short_frames_are_refused_without_panicking() {
        let (_, mut rx) = pair(GameChannelKind::Unreliable);
        for len in [0usize, 1, 7, 8, 23] {
            assert_eq!(rx.decrypt(&vec![0u8; len]), Err(ChannelError::Decrypt));
        }
        assert_eq!(rx.highest(), None);
    }
}
