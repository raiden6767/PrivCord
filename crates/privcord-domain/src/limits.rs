//! Fixed limits shared by every platform (`packages/protocol/src/constants.ts`). Changing one changes the wire rules.

pub const PROTOCOL_VERSION: u64 = 1;
/// Maximum message length in Unicode code points.
pub const MAX_TEXT_LENGTH: usize = 4000;
/// Maximum size of a retry/deduplication identifier (UTF-16 code units, as the TypeScript implementation counts).
pub const MAX_CLIENT_MESSAGE_ID_LENGTH: usize = 64;
pub const MAX_TEXT_BYTES: usize = 16_000;
/// Hard limit on group size, including the creator.
pub const MAX_GROUP_MEMBERS: usize = 10;
/// Largest file that can be sent in a direct chat (2 GB; kept under 2^31 so a size fits the apps' 32-bit integers). It travels in windows, each answered by the receiver, and a transfer that is
/// cut off goes on from the last saved point.
pub const MAX_FILE_BYTES: usize = 2_000_000_000;
/// Combined logical size of committed attachments and reserved partial files on one device.
pub const MAX_STORED_FILE_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Largest file sent to a group: every member gets its own copy, so it stays small (50 MiB).
pub const MAX_GROUP_FILE_BYTES: usize = 50 * 1024 * 1024;
/// The largest file versions before windows could take: a receiver that does not answer is sent a file of this size or
/// less in one go, and anything bigger is not offered to it.
pub const LEGACY_MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
/// Chunks the sender has in flight before the receiver has said how far it got (768 KiB).
pub const FILE_WINDOW_CHUNKS: usize = 64;
/// The receiver says how far it got after every this many chunks.
pub const FILE_ACK_EVERY: usize = 32;
/// Raw bytes per file chunk.
pub const FILE_CHUNK_BYTES: usize = 12 * 1024;
/// Longest quoted snippet carried with a reply, in code points.
pub const MAX_REPLY_PREVIEW: usize = 120;
pub const MAX_FILE_NAME: usize = 120;
pub const MAX_INCOMING_PER_PEER: usize = 2;
pub const MAX_FILE_CHUNKS: usize = MAX_FILE_BYTES.div_ceil(FILE_CHUNK_BYTES);
pub const MAX_CHANNEL_NAME: usize = 32;
/// The reliable binary game channel on a peer's WebRTC connection (linked play; carries the fps-net reliable stream).
pub const GAME_CHANNEL_RELIABLE: &str = "duochat-game";
/// The unreliable binary game channel: ordered:false with no retransmits, for latency-sensitive snapshots and inputs.
pub const GAME_CHANNEL_UNRELIABLE: &str = "duochat-game-unrel";
/// Largest binary game frame (counter prefix included in what the sender hands over is the plaintext; this bounds the wire frame).
pub const MAX_GAME_FRAME_BYTES: usize = 64 * 1024;
/// The game crypto negotiation string in the `game_caps` frame: directional keys derived from the established PQ root.
pub const GAME_CRYPTO_V1: &str = "pq-game-v1";
pub const MAX_CHANNEL_TEXT: usize = 500;
pub const MESH_MAX_TTL: u32 = 7;
pub const MESH_CARRY_MS: u64 = 30 * 60 * 1000;
