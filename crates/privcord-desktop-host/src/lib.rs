//! The engine, hosted for the Windows desktop shell (milestone M7).
//!
//! The desktop UI is a web page; the engine is Rust in the Tauri shell. This crate is the seam between them and has no
//! Tauri code, so it builds and is tested on any machine: the shell gives it the platform ports (secure storage, a way to
//! send frames to the page, a notifier) and the page talks to it in JSON:
//!
//! * [`DesktopHost::invoke`] runs one named command (`"send_message"`, `"link_up"`, `"frame_received"`, `"snapshot"`, ...)
//!   with a JSON object of arguments and returns JSON.
//! * [`DesktopHost::next_event`] waits for the next engine event and returns it as JSON.
//!
//! It reuses `privcord-ffi`'s `PrivcordEngine`, so the desktop and Android apps run exactly the same engine surface.
//! Commands are added here as the page moves onto the engine; an unknown command is an error, never a silent no-op.

pub mod autobackup;
mod chat_refresh;
pub mod lan;
pub mod native_signaling;
pub mod sealed_file;
pub mod update_guard;

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use privcord_ffi::{
    GameOpenActionDto, GameTransportCallbacks, LinkKind, NotifierCallbacks, PathKind,
    PrivcordEngine, SecureStoreCallbacks, SignalKindDto, TransportCallbacks,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, Weak};

/// What went wrong, as a short stable string the page can show or branch on.
pub type HostError = String;

pub struct DesktopHost {
    engine: Arc<PrivcordEngine>,
    page_transport: Arc<dyn TransportCallbacks>,
    chat_refresh: Mutex<chat_refresh::ChatRefresh>,
    /// Connections to the account's other devices on the local network, once started (`start_lan`).
    lan: Arc<Mutex<Option<lan::Lan>>>,
}

/// The shell's transport, with frames for a device we reach on the local network sent there instead.
struct LanRouted {
    inner: Arc<dyn TransportCallbacks>,
    lan: Arc<Mutex<Option<lan::Lan>>>,
}

impl TransportCallbacks for LanRouted {
    fn send(&self, peer: String, frame: String) -> bool {
        if let Some(written) = self
            .lan
            .lock()
            .ok()
            .and_then(|lan| lan.as_ref()?.send_if_connected(&peer, &frame))
        {
            // If a LAN write fails, the engine reconnects and retries on a fresh session.
            return written;
        }
        self.inner.send(peer, frame)
    }
    fn send_raw(&self, link: String, frame: String) -> bool {
        self.inner.send_raw(link, frame)
    }
    fn close(&self, peer: String) {
        if let Ok(lan) = self.lan.lock() {
            if let Some(l) = lan.as_ref() {
                l.close(&peer);
            }
        }
        self.inner.close(peer);
    }
    fn signal_available(&self) -> bool {
        self.inner.signal_available()
    }
    fn signal_subscribe(&self, mailbox: String) -> bool {
        self.inner.signal_subscribe(mailbox)
    }
    fn signal_unsubscribe(&self, mailbox: String) {
        self.inner.signal_unsubscribe(mailbox);
    }
    fn signal_put(
        &self,
        mailbox: String,
        blob: String,
        kind: privcord_ffi::SignalKind,
        ttl_sec: u32,
    ) -> bool {
        self.inner.signal_put(mailbox, blob, kind, ttl_sec)
    }
}

/// The engine, as the local-network side sees it (weak: the engine owns the transport that owns the network side).
struct EngineLan(Weak<PrivcordEngine>, Arc<dyn TransportCallbacks>);

impl lan::LanEngine for EngineLan {
    fn beacon(&self, port: u16) -> Option<String> {
        self.0.upgrade()?.lan_beacon(port).ok().flatten()
    }
    fn seen(&self, beacon: &str) -> Option<(String, u16, bool)> {
        let p = self
            .0
            .upgrade()?
            .lan_beacon_seen(beacon.to_owned())
            .ok()??;
        Some((p.address, p.port, p.initiator))
    }
    fn link_up(&self, peer: &str) {
        if let Some(e) = self.0.upgrade() {
            // The engine authenticates and encrypts the link itself, with both devices' own keys.
            self.1.close(peer.to_owned());
            let _ = e.link_up(peer.to_owned(), PathKind::DirectLan, LinkKind::Open);
        }
    }
    fn frame(&self, peer: &str, text: &str) {
        if let Some(e) = self.0.upgrade() {
            let _ = queued(|| e.frame_received(peer.to_owned(), text.to_owned()));
        }
    }
    fn link_down(&self, peer: &str) {
        if let Some(e) = self.0.upgrade() {
            let _ = e.link_down(peer.to_owned());
        }
    }
}

impl std::fmt::Debug for DesktopHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DesktopHost(..)")
    }
}

fn text(args: &Value, key: &str) -> Result<String, HostError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("missing text argument `{key}`"))
}

fn maybe_text(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn number(args: &Value, key: &str) -> Result<u32, HostError> {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| format!("missing number argument `{key}`"))
}

fn big(args: &Value, key: &str) -> Result<i64, HostError> {
    args.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("missing number argument `{key}`"))
}

fn minutes(args: &Value, key: &str) -> Result<u16, HostError> {
    u16::try_from(number(args, key)?).map_err(|_| format!("missing number argument `{key}`"))
}

fn texts(args: &Value, key: &str) -> Result<Vec<String>, HostError> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .ok_or_else(|| format!("missing list argument `{key}`"))
}

/// File bytes cross the page boundary as base64 text.
fn bytes(args: &Value, key: &str) -> Result<Vec<u8>, HostError> {
    B64.decode(text(args, key)?)
        .map_err(|_| format!("`{key}` is not valid base64"))
}

fn flag(args: &Value, key: &str) -> Result<bool, HostError> {
    args.get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("missing true/false argument `{key}`"))
}

fn path_kind(name: &str) -> Result<PathKind, HostError> {
    match name {
        "direct_lan" => Ok(PathKind::DirectLan),
        "direct_nat" => Ok(PathKind::DirectNat),
        "relayed" => Ok(PathKind::Relayed),
        "bluetooth" => Ok(PathKind::Bluetooth),
        "unknown" => Ok(PathKind::Unknown),
        other => Err(format!("unknown path `{other}`")),
    }
}

fn link_kind(name: &str) -> Result<LinkKind, HostError> {
    match name {
        // A WebRTC data channel is already encrypted; the engine speaks its peer handshake over it.
        "encrypted" => Ok(LinkKind::Encrypted),
        "open" => Ok(LinkKind::Open),
        // Bluetooth, the way the other apps run it.
        "layered" => Ok(LinkKind::Layered),
        other => Err(format!("unknown link kind `{other}`")),
    }
}

/// Game frames reach the page as base64 text, not as a JSON array of numbers (about five times the size).
fn game_bytes_as_base64(mut event: Value) -> Value {
    if let Some(bytes) = event.get_mut("GameBytes").and_then(|g| g.get_mut("bytes")) {
        if let Some(numbers) = bytes.as_array() {
            let raw: Vec<u8> = numbers
                .iter()
                .filter_map(|n| n.as_u64().and_then(|n| u8::try_from(n).ok()))
                .collect();
            *bytes = Value::String(B64.encode(raw));
        }
    }
    event
}

/// One game frame as base64 text, for the page (see [`game_bytes_as_base64`]).
pub fn encode_game_frame(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

/// The body of a notification the shell shows from the tray, or `None` when notifications are off. `saved` is the page's
/// last notification choices (`{"notify": bool, "previews": bool}`); when they are unknown (no credential store to keep
/// them, an unreadable file) the message text stays hidden, as it is by default in the app.
pub fn tray_notification_body(saved: &Value, preview: String, summary: bool) -> Option<String> {
    if saved.get("notify").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    Some(if summary {
        "More new messages. Open PrivCord to read them.".to_owned()
    } else if saved.get("previews").and_then(Value::as_bool) == Some(true) {
        preview
    } else {
        "Open PrivCord to read it.".to_owned()
    })
}

fn signal_kind(name: &str) -> Result<SignalKindDto, HostError> {
    match name {
        "ready" => Ok(SignalKindDto::Ready),
        "offer" => Ok(SignalKindDto::Offer),
        "answer" => Ok(SignalKindDto::Answer),
        "renegotiate_offer" => Ok(SignalKindDto::RenegotiateOffer),
        "renegotiate_answer" => Ok(SignalKindDto::RenegotiateAnswer),
        other => Err(format!("unknown signal `{other}`")),
    }
}

fn json_of<T: serde::Serialize>(value: &T) -> Result<Value, HostError> {
    serde_json::to_value(value).map_err(|e| e.to_string())
}

fn unit<E: std::fmt::Debug>(result: Result<(), E>) -> Result<Value, HostError> {
    result.map(|()| Value::Null).map_err(failed)
}

/// Hands something that arrived (a frame, a relay blob) to the engine's queue. A full queue is a burst, not a refusal:
/// wait for room instead of dropping it (its sender, or the relay's cursor, has already moved on). Only a stopped engine
/// refuses. Called on plain threads (the relay and network threads, and commands run off the async runtime), never on
/// an async task.
fn queued(
    mut push: impl FnMut() -> Result<(), privcord_ffi::FfiError>,
) -> Result<(), privcord_ffi::FfiError> {
    loop {
        match push() {
            Err(privcord_ffi::FfiError::Busy) => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            done => return done,
        }
    }
}

fn failed<E: std::fmt::Debug>(e: E) -> HostError {
    format!("{e:?}")
}

impl DesktopHost {
    /// Start the engine on the database at `db_path`. `context` is the app's conversation id ("duo" unless the build
    /// sets another); it must match the other apps'.
    pub fn start(
        db_path: &str,
        context: &str,
        secure: Arc<dyn SecureStoreCallbacks>,
        transport: Arc<dyn TransportCallbacks>,
        notifier: Arc<dyn NotifierCallbacks>,
    ) -> Result<Self, HostError> {
        let lan = Arc::new(Mutex::new(None));
        let page_transport = transport.clone();
        let transport = Arc::new(LanRouted {
            inner: transport,
            lan: lan.clone(),
        });
        let engine = PrivcordEngine::start(
            db_path.to_owned(),
            context.to_owned(),
            secure,
            transport,
            notifier,
        )
        .map_err(failed)?;
        Ok(Self {
            engine,
            page_transport,
            lan,
            chat_refresh: Mutex::default(),
        })
    }

    /// Install the sender for binary game frames (linked play): the shell
    /// forwards each frame to the page, which writes it to the game channel.
    pub fn set_game_transport(
        &self,
        callbacks: Arc<dyn GameTransportCallbacks>,
    ) -> Result<(), HostError> {
        self.engine.set_game_transport(callbacks).map_err(failed)
    }

    /// Find the account's other devices on the local network and link to them directly (no internet needed). Once.
    pub fn start_lan(&self, config: lan::LanConfig) -> Result<(), HostError> {
        let mut lan = self
            .lan
            .lock()
            .map_err(|_| "LAN state is poisoned".to_owned())?;
        if lan.is_some() {
            return Ok(());
        }
        let started = lan::Lan::start(
            config,
            Arc::new(EngineLan(
                Arc::downgrade(&self.engine),
                self.page_transport.clone(),
            )),
        )
        .map_err(failed)?;
        *lan = Some(started);
        Ok(())
    }

    /// Turn local-network discovery on or off as the selected transport policy changes.
    pub fn set_lan_enabled(&self, enabled: bool) -> Result<(), HostError> {
        if enabled {
            self.start_lan(lan::LanConfig::default())
        } else {
            let old = self
                .lan
                .lock()
                .map_err(|_| "LAN state is poisoned".to_owned())?
                .take();
            if let Some(old) = old {
                old.stop();
            }
            Ok(())
        }
    }

    /// Run one command. Arguments are a JSON object; the result is JSON (`null` when there is nothing to return).
    /// Sends a file whose bytes arrive as they are (the page hands them over raw, not as base64 text inside JSON, which
    /// for a 50 MB file would be a 67 MB string). `args` carries `peer` or `group`, `name`, `mime` and maybe `reply_to`.
    pub fn send_file_bytes(&self, args: &Value, data: Vec<u8>) -> Result<Value, HostError> {
        let e = &self.engine;
        let id = if let Some(group) = maybe_text(args, "group") {
            e.send_group_file(
                group,
                text(args, "name")?,
                text(args, "mime")?,
                data,
                maybe_text(args, "reply_to"),
            )
        } else {
            e.send_file(
                text(args, "peer")?,
                text(args, "name")?,
                text(args, "mime")?,
                data,
                maybe_text(args, "reply_to"),
            )
        }
        .map_err(failed)?;
        Ok(json!(id))
    }

    /// One piece of a file the page is handing over (`args`: `id`, `size`, `offset`), its bytes as they are.
    pub fn upload_write_bytes(&self, args: &Value, data: Vec<u8>) -> Result<Value, HostError> {
        let (size, offset) = (
            args.get("size").and_then(Value::as_u64),
            args.get("offset").and_then(Value::as_u64),
        );
        let (Some(size), Some(offset)) = (size, offset) else {
            return Err("missing size or offset".into());
        };
        self.engine
            .write_file_upload(text(args, "id")?, size, offset, data)
            .map_err(failed)?;
        Ok(Value::Null)
    }

    /// Writes a stored file to `path` a piece at a time. Returns `{name, mime}`, or `null` if it is no longer stored.
    pub fn save_file_to(&self, message_id: &str, path: &str) -> Result<Value, HostError> {
        Ok(self
            .engine
            .save_file_path(message_id.to_owned(), path.to_owned())
            .map_err(failed)?
            .map_or(Value::Null, |f| json!({ "name": f.name, "mime": f.mime })))
    }

    /// The bytes of a stored file as they are, or `None` if it is no longer stored.
    pub fn load_file_bytes(&self, message_id: &str) -> Result<Option<Vec<u8>>, HostError> {
        Ok(self
            .engine
            .load_file(message_id.to_owned())
            .map_err(failed)?
            .map(|f| f.data))
    }

    pub fn invoke(&self, command: &str, args: &Value) -> Result<Value, HostError> {
        // The native LAN link is authoritative for a linked device until that socket closes.
        // Late WebRTC events must not replace its handshake or close it (including when the page goes to the tray).
        if matches!(
            command,
            "link_up" | "link_down" | "frame_received" | "set_link_path"
        ) && args
            .get("peer")
            .and_then(Value::as_str)
            .is_some_and(|peer| {
                self.lan
                    .lock()
                    .ok()
                    .and_then(|lan| lan.as_ref().map(|l| l.connected(peer)))
                    .unwrap_or(false)
            })
        {
            // The page must not count a suppressed `link_up` as a link: it closes that WebRTC/Bluetooth link instead,
            // or it would block a new dial once the LAN socket drops.
            return Ok(if command == "link_up" {
                json!({ "ignored": true })
            } else {
                Value::Null
            });
        }
        let e = &self.engine;
        match command {
            // identity
            "create_identity" => Ok(json!(e.create_identity().map_err(failed)?)),
            "recover_identity" => {
                e.recover_identity(
                    text(args, "phrase")?,
                    maybe_text(args, "passphrase").unwrap_or_default(),
                )
                .map_err(failed)?;
                Ok(Value::Null)
            }
            "own_card" => Ok(json!(e
                .own_card(maybe_text(args, "name"))
                .map_err(failed)?)),
            "set_display_name" => {
                e.set_display_name(text(args, "name")?).map_err(failed)?;
                Ok(Value::Null)
            }
            // contacts and invites
            "add_contact" => Ok(json!(e
                .add_contact(text(args, "card")?, flag(args, "verified")?)
                .map_err(failed)?)),
            "create_invite" => json_of(&e.create_invite().map_err(failed)?),
            "preview_invite" => json_of(&e.preview_invite(text(args, "text")?).map_err(failed)?),
            "accept_invite" => Ok(json!(e
                .accept_invite(text(args, "text")?)
                .map_err(failed)?)),
            // a big file handed over in pieces (`engine_upload_write` carries the pieces): see `upload_write_bytes`
            "begin_file_upload" => Ok(json!(e
                .begin_file_upload(
                    args.get("size")
                        .and_then(Value::as_u64)
                        .ok_or("missing number argument `size`")?
                )
                .map_err(failed)?)),
            "finish_file_upload" => {
                let size = args
                    .get("size")
                    .and_then(Value::as_u64)
                    .ok_or("missing number argument `size`")?;
                let id = if let Some(group) = maybe_text(args, "group") {
                    e.finish_group_file_upload(
                        group,
                        text(args, "id")?,
                        text(args, "name")?,
                        text(args, "mime")?,
                        size,
                        maybe_text(args, "reply_to"),
                    )
                } else {
                    e.finish_file_upload(
                        text(args, "peer")?,
                        text(args, "id")?,
                        text(args, "name")?,
                        text(args, "mime")?,
                        size,
                        maybe_text(args, "reply_to"),
                    )
                }
                .map_err(failed)?;
                Ok(json!(id))
            }
            "cancel_file_upload" => {
                e.cancel_file_upload(text(args, "id")?).map_err(failed)?;
                Ok(Value::Null)
            }
            // messages
            "send_message" => Ok(json!(e
                .send_message(
                    text(args, "peer")?,
                    text(args, "text")?,
                    maybe_text(args, "reply_to")
                )
                .map_err(failed)?)),
            "mark_read" => {
                e.mark_read(text(args, "peer")?).map_err(failed)?;
                Ok(Value::Null)
            }
            // links: the page tells the engine when its WebRTC or Bluetooth link opens, closes, or receives a frame
            "link_up" => {
                e.link_up(
                    text(args, "peer")?,
                    path_kind(&text(args, "path")?)?,
                    link_kind(&text(args, "kind")?)?,
                )
                .map_err(failed)?;
                Ok(Value::Null)
            }
            "link_down" => {
                e.link_down(text(args, "peer")?).map_err(failed)?;
                Ok(Value::Null)
            }
            "frame_received" => {
                let (peer, frame) = (text(args, "peer")?, text(args, "frame")?);
                queued(|| e.frame_received(peer.clone(), frame.clone())).map_err(failed)?;
                Ok(Value::Null)
            }
            "reset_dial_backoff" => {
                e.reset_dial_backoff(maybe_text(args, "peer"))
                    .map_err(failed)?;
                Ok(Value::Null)
            }
            // signaling: blobs that arrive from a relay, and connection setup to a friend
            "signal_blob" => {
                let (mailbox, blob) = (text(args, "mailbox")?, text(args, "blob")?);
                queued(|| e.signal_blob(mailbox.clone(), blob.clone())).map_err(failed)?;
                Ok(Value::Null)
            }
            "send_signal" => {
                e.send_signal(
                    text(args, "peer")?,
                    signal_kind(&text(args, "kind")?)?,
                    maybe_text(args, "sdp"),
                )
                .map_err(failed)?;
                Ok(Value::Null)
            }
            // linked play: binary game channels on a live peer link. Bytes
            // cross as base64, like file bytes. Unlike chat frames these are
            // NOT retried on Busy here: Busy means not delivered, and the
            // page must know (a reliable frame then takes the channels down
            // and they reopen with a resync, see the engine's game contract).
            "open_game" => {
                let action = e.open_game(text(args, "peer")?).map_err(failed)?;
                Ok(json!(match action {
                    GameOpenActionDto::OfferRenegotiation => "offer_renegotiation",
                    GameOpenActionDto::WaitForPeer => "wait_for_peer",
                    GameOpenActionDto::AlreadyReady => "already_ready",
                }))
            }
            "close_game" => {
                e.close_game(text(args, "peer")?).map_err(failed)?;
                Ok(Value::Null)
            }
            "send_game" => {
                e.send_game(
                    text(args, "peer")?,
                    flag(args, "reliable")?,
                    bytes(args, "data")?,
                )
                .map_err(failed)?;
                Ok(Value::Null)
            }
            "game_bytes_received" => {
                e.game_bytes_received(
                    text(args, "peer")?,
                    flag(args, "reliable")?,
                    bytes(args, "data")?,
                )
                .map_err(failed)?;
                Ok(Value::Null)
            }
            "game_channel" => {
                e.game_channel(
                    text(args, "peer")?,
                    flag(args, "reliable")?,
                    flag(args, "open")?,
                )
                .map_err(failed)?;
                Ok(Value::Null)
            }
            // groups
            "create_group" => Ok(json!(e
                .create_group(text(args, "name")?, texts(args, "members")?)
                .map_err(failed)?)),
            "add_group_member" => {
                unit(e.add_group_member(text(args, "group")?, text(args, "uid")?))
            }
            "remove_group_member" => {
                unit(e.remove_group_member(text(args, "group")?, text(args, "uid")?))
            }
            "leave_group" => unit(e.leave_group(text(args, "group")?)),
            "recreate_legacy_group" => Ok(json!(e
                .recreate_legacy_group(text(args, "old_id")?)
                .map_err(failed)?)),
            "dismiss_legacy_group" => unit(e.dismiss_legacy_group(text(args, "old_id")?)),
            "rename_group" => unit(e.rename_group(text(args, "group")?, text(args, "name")?)),
            "send_group_message" => Ok(json!(e
                .send_group_message(
                    text(args, "group")?,
                    text(args, "text")?,
                    maybe_text(args, "reply_to")
                )
                .map_err(failed)?)),
            // files (bytes are base64)
            "send_file" => Ok(json!(e
                .send_file(
                    text(args, "peer")?,
                    text(args, "name")?,
                    text(args, "mime")?,
                    bytes(args, "data")?,
                    maybe_text(args, "reply_to")
                )
                .map_err(failed)?)),
            "send_group_file" => Ok(json!(e
                .send_group_file(
                    text(args, "group")?,
                    text(args, "name")?,
                    text(args, "mime")?,
                    bytes(args, "data")?,
                    maybe_text(args, "reply_to")
                )
                .map_err(failed)?)),
            "load_file" => Ok(
                match e.load_file(text(args, "message_id")?).map_err(failed)? {
                    Some(f) => {
                        json!({ "name": f.name, "mime": f.mime, "data": B64.encode(f.data) })
                    }
                    None => Value::Null,
                },
            ),
            // public channels
            "join_channel" => Ok(json!(e
                .join_channel(text(args, "name")?)
                .map_err(failed)?)),
            "leave_channel" => unit(e.leave_channel(text(args, "name")?)),
            "send_channel_message" => Ok(json!(e
                .send_channel_message(text(args, "name")?, text(args, "text")?)
                .map_err(failed)?)),
            // contacts and people
            "set_checked" => unit(e.set_checked(text(args, "uid")?, flag(args, "checked")?)),
            "rename_contact" => unit(e.rename_contact(text(args, "uid")?, text(args, "name")?)),
            "remove_contact" => unit(e.remove_contact(text(args, "uid")?)),
            "set_muted" => unit(e.set_muted(text(args, "uid")?, flag(args, "muted")?)),
            "toggle_pin" => unit(e.toggle_pin(text(args, "conversation")?)),
            "set_archived" => {
                unit(e.set_archived(text(args, "conversation")?, flag(args, "archived")?))
            }
            "set_silent" => unit(e.set_silent(text(args, "conversation")?, flag(args, "silent")?)),
            "set_mute_until" => {
                unit(e.set_mute_until(text(args, "conversation")?, big(args, "until_ms")?))
            }
            "set_quiet_hours" => unit(e.set_quiet_hours(
                flag(args, "enabled")?,
                minutes(args, "from")?,
                minutes(args, "to")?,
            )),
            "prefs" => {
                Ok(serde_json::from_str(&e.prefs_json().map_err(failed)?).unwrap_or(Value::Null))
            }
            "message_receipts" => Ok(serde_json::from_str(
                &e.message_receipts_json(text(args, "message_id")?)
                    .map_err(failed)?,
            )
            .unwrap_or(Value::Null)),
            "mesh_hops" => {
                Ok(serde_json::from_str(&e.mesh_hops_json().map_err(failed)?)
                    .unwrap_or(Value::Null))
            }
            "set_secure_screen" => unit(e.set_secure_screen(flag(args, "on")?)),
            "diagnostics" => Ok(json!(e
                .diagnostics_json(text(args, "app")?)
                .map_err(failed)?)),
            "diag_log" => {
                e.diag_log(
                    text(args, "category")?,
                    text(args, "event")?,
                    text(args, "detail")?,
                );
                Ok(Value::Null)
            }
            "diag_export" => Ok(json!(e
                .diag_export(text(args, "about")?)
                .map_err(failed)?)),
            "diag_clear" => unit(e.diag_clear()),
            "set_diag_enabled" => unit(
                e.set_diag_enabled(args.get("enabled").and_then(Value::as_bool).unwrap_or(true)),
            ),
            "diag_status" => {
                Ok(serde_json::from_str(&e.diag_status_json().map_err(failed)?)
                    .unwrap_or(Value::Null))
            }
            "self_test" => {
                Ok(serde_json::from_str(&e.self_test_json().map_err(failed)?)
                    .unwrap_or(Value::Null))
            }
            "storage_by_chat" => Ok(serde_json::from_str(
                &e.storage_by_chat_json().map_err(failed)?,
            )
            .unwrap_or(Value::Null)),
            "insight" => {
                let out = e
                    .insight(text(args, "name")?, text(args, "input")?)
                    .map_err(failed)?;
                Ok(serde_json::from_str(&out).unwrap_or(Value::Null))
            }
            "quick_times" => Ok(
                serde_json::from_str(&e.quick_send_times_json().map_err(failed)?)
                    .unwrap_or(Value::Null),
            ),
            "set_utc_offset" => unit(
                e.set_utc_offset_minutes(
                    args.get("minutes")
                        .and_then(Value::as_i64)
                        .and_then(|m| i32::try_from(m).ok())
                        .ok_or_else(|| "missing number argument `minutes`".to_owned())?,
                ),
            ),
            "chat_tool" => Ok(json!(e
                .chat_tool(
                    text(args, "action")?,
                    text(args, "id")?,
                    text(args, "value")?
                )
                .map_err(failed)?)),
            "should_notify" => Ok(json!(e
                .should_notify(text(args, "conversation")?)
                .map_err(failed)?)),
            "request_chat" => unit(e.request_chat(text(args, "uid")?)),
            "set_accept_requests" => unit(e.set_accept_requests(flag(args, "value")?)),
            "set_group_only" => unit(e.set_group_only(flag(args, "value")?)),
            "set_store_forward" => unit(e.set_store_forward(flag(args, "value")?)),
            "accept_request" => Ok(json!(e
                .accept_request(text(args, "uid")?)
                .map_err(failed)?)),
            "dismiss_request" => unit(e.dismiss_request(text(args, "uid")?)),
            "stop_invite" => unit(e.stop_invite()),
            "retry_answer" => unit(e.retry_answer()),
            "clear_answer" => unit(e.clear_answer()),
            // message actions
            "delete_message" => {
                unit(e.delete_message(text(args, "message_id")?, flag(args, "everyone")?))
            }
            "react" => unit(e.react(text(args, "message_id")?, text(args, "emoji")?)),
            "retry_message" => unit(e.retry_message(text(args, "message_id")?)),
            "mark_conversation_read" => unit(e.mark_conversation_read(text(args, "conversation")?)),
            "search" => json_of(
                &e.search(text(args, "query")?, number(args, "limit").unwrap_or(50))
                    .map_err(failed)?,
            ),
            // Bluetooth: the secret shared with a friend (hex), from which the page works out the tags to scan for
            "ble_secret" => Ok(json!(e
                .ble_secret(text(args, "peer")?)
                .map_err(failed)?
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>())),
            // link bookkeeping
            "set_link_path" => {
                unit(e.set_link_path(text(args, "peer")?, path_kind(&text(args, "path")?)?))
            }
            // backup and wiping
            "start_device_link" => Ok(json!(e.start_device_link().map_err(failed)?)),
            "join_device_link" => {
                unit(e.join_device_link(text(args, "code")?, text(args, "name")?))
            }
            "start_scan_link_offer" => Ok(json!(e
                .start_scan_link_offer(text(args, "name")?)
                .map_err(failed)?)),
            "host_scanned_link" => unit(e.host_scanned_link(text(args, "code")?)),
            "submit_link_code" => Ok(json!(e
                .submit_link_code(text(args, "digits")?)
                .map_err(failed)?)),
            "confirm_device_link" => unit(
                e.confirm_device_link(args.get("accept").and_then(Value::as_bool).unwrap_or(false)),
            ),
            "cancel_device_link" => unit(e.cancel_device_link()),
            "request_device_removal" => unit(e.request_device_removal(text(args, "device")?)),
            "schedule_message" => unit(e.schedule_message(
                text(args, "target")?,
                args.get("group").and_then(Value::as_bool).unwrap_or(false),
                text(args, "text")?,
                args.get("at").and_then(Value::as_i64).unwrap_or(0),
            )),
            "cancel_scheduled" => unit(e.cancel_scheduled(text(args, "id")?)),
            "cancel_device_removal" => unit(e.cancel_device_removal(text(args, "device")?)),
            "remove_device_now" => unit(
                e.remove_device_now(
                    text(args, "device")?,
                    text(args, "phrase")?,
                    args.get("passphrase")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                ),
            ),
            "server_verify_proof" => Ok(json!(privcord_crypto::server_identity::verify_proof(
                &text(args, "key")?,
                &text(args, "nonce")?,
                &text(args, "sig")?
            ))),
            "server_verify_capabilities" => Ok(json!(
                privcord_crypto::server_identity::verify_capabilities(
                    &text(args, "key")?,
                    &text(args, "nonce")?,
                    &text(args, "proof")?
                )
            )),
            "server_verify_private_capabilities" => Ok(json!(
                privcord_crypto::server_identity::verify_private_capabilities(
                    &text(args, "key")?,
                    &text(args, "nonce")?,
                    &text(args, "network")?,
                    &text(args, "proof")?
                )
            )),
            "server_verify_private_profile" => Ok(json!(
                privcord_crypto::server_identity::verify_private_profile(
                    &text(args, "key")?,
                    &text(args, "nonce")?,
                    &text(args, "network")?,
                    &text(args, "proof")?
                )
            )),
            "server_fingerprint" => Ok(json!(privcord_crypto::server_identity::fingerprint(
                &text(args, "key")?
            ))),
            "set_bulk_allowed" => unit(
                e.set_bulk_allowed(args.get("allowed").and_then(Value::as_bool).unwrap_or(true)),
            ),
            "export_backup" => Ok(json!(e
                .export_backup(text(args, "passphrase")?)
                .map_err(failed)?)),
            "import_backup" => json_of(
                &e.import_backup(text(args, "text")?, text(args, "passphrase")?)
                    .map_err(failed)?,
            ),
            "wipe_conversation" => json_of(
                &e.wipe_conversation(
                    text(args, "conversation")?,
                    flag(args, "erase_session").unwrap_or(false),
                )
                .map_err(failed)?,
            ),
            "wipe_everything" => {
                let mut refresh = self.chat_refresh.lock().map_err(failed)?;
                *refresh = chat_refresh::ChatRefresh::default();
                json_of(&e.wipe_everything().map_err(failed)?)
            }

            // everything the screens show
            "snapshot" => json_of(&e.snapshot().map_err(failed)?),
            // the same with only the newest messages of each chat, and the older ones a page at a time
            "snapshot_recent" => json_of(
                &e.snapshot_recent(number(args, "per_chat")?)
                    .map_err(failed)?,
            ),
            "send_recipients" => json_of(&e.send_recipients().map_err(failed)?),
            "chat_refresh" => {
                let expanded = match args.get("expanded") {
                    Some(value) => {
                        serde_json::from_value(value.clone()).map_err(|e| e.to_string())?
                    }
                    None => Default::default(),
                };
                let mut refresh = self.chat_refresh.lock().map_err(failed)?;
                let base = args.get("base").and_then(Value::as_str);
                let window = e
                    .desktop_snapshot(
                        number(args, "per_chat")?,
                        expanded,
                        refresh.known_versions(base),
                    )
                    .map_err(failed)?;
                refresh.update(base, window)
            }
            "messages_before" => json_of(
                &e.messages_before(
                    text(args, "conversation")?,
                    maybe_text(args, "before"),
                    number(args, "limit")?,
                )
                .map_err(failed)?,
            ),
            other => Err(format!("unknown command `{other}`")),
        }
    }

    /// Wait up to `timeout_ms` for the next engine event; `None` if none came. Events are serde's default JSON for the
    /// FFI event type: `{"MessageAdded": {"conversation": ..., "message_id": ..., "own": false}}`.
    pub fn next_event(&self, timeout_ms: u32) -> Option<Value> {
        self.engine
            .next_event(timeout_ms)
            .and_then(|event| serde_json::to_value(event).ok())
            .map(game_bytes_as_base64)
    }

    /// Stop the engine and wait for it to finish. Safe to call more than once.
    pub fn shutdown(&self) {
        let lan = self.lan.lock().ok().and_then(|mut lan| lan.take());
        if let Some(lan) = lan {
            lan.stop();
        }
        let _ = self.engine.shutdown();
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod game_bytes_tests {
    use super::*;

    #[test]
    fn game_bytes_cross_to_the_page_as_base64_and_other_events_are_untouched() {
        let event = json!({ "GameBytes": { "peer": "p", "reliable": true, "bytes": [5, 6] } });
        let out = game_bytes_as_base64(event);
        assert_eq!(out["GameBytes"]["bytes"], json!("BQY="));
        assert_eq!(out["GameBytes"]["peer"], json!("p"));
        let other = json!({ "GameReady": { "peer": "p" } });
        assert_eq!(game_bytes_as_base64(other.clone()), other);
        assert_eq!(encode_game_frame(&[9, 8, 7]), "CQgH");
    }

    #[test]
    fn tray_notifications_hide_the_text_unless_previews_are_known_to_be_on() {
        let hidden = Some("Open PrivCord to read it.".to_owned());
        assert_eq!(
            tray_notification_body(&Value::Null, "secret".into(), false),
            hidden
        );
        assert_eq!(
            tray_notification_body(&json!({ "notify": true }), "secret".into(), false),
            hidden
        );
        assert_eq!(
            tray_notification_body(
                &json!({ "notify": true, "previews": true }),
                "hi".into(),
                false
            ),
            Some("hi".to_owned())
        );
        assert_eq!(
            tray_notification_body(
                &json!({ "notify": false, "previews": true }),
                "hi".into(),
                false
            ),
            None
        );
    }
}
