//! Group membership as a signed event log (`groups/events.ts`, `groups/log.ts`).
//!
//! A group is a set of signed events (create, add, remove, rename) that name the events they were written after
//! (`deps`). Every device collects the same events and *folds* them in the same deterministic order, so every device
//! reaches the same member list without a server. Events that arrive before the events they depend on wait in a bounded
//! buffer. An event that was not signed by a current member, or breaks a rule (only admins remove others, at most 10
//! members), simply has no effect, on every device alike.

use crate::{
    canonical::canonical_json,
    card::ContactCard,
    devices::{Author, DeviceList},
    error::CryptoError,
    identity::{uid_from_keys, verify_identity_proof, verify_signature, Identity},
    kdf::sha256_hex,
};
use privcord_domain::{
    blob::PublicJwk,
    codec,
    limits::MAX_GROUP_MEMBERS,
    text::{cmp_utf16, utf16_len},
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const MAX_GROUP_NAME: usize = 60;
pub const MAX_EVENTS_PER_GROUP: usize = 5000;
pub const MAX_PENDING_EVENTS: usize = 300;
/// How many events one member other than the creator (the admin) may put in a group's log, and how much of the log only
/// the creator may fill: a member flooding the log must not leave the admin without room to remove them.
pub const MAX_EVENTS_PER_ACTOR: usize = MAX_EVENTS_PER_GROUP / MAX_GROUP_MEMBERS;
const CREATOR_RESERVE: usize = MAX_EVENTS_PER_ACTOR;
const MAX_DEPS: usize = 64;
/// How many times the log is folded at most while the events anchored by others settle (each round can only add
/// anchors that the previous one made effective; real logs settle in two).
const MAX_ANCHOR_ROUNDS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventType {
    Create,
    Add,
    Remove,
    Rename,
}

impl EventType {
    fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Add => "add",
            Self::Remove => "remove",
            Self::Rename => "rename",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "create" => Self::Create,
            "add" => Self::Add,
            "remove" => Self::Remove,
            "rename" => Self::Rename,
            _ => return None,
        })
    }
}

/// One signed event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupEvent {
    pub event_id: String,
    pub group_id: String,
    pub kind: EventType,
    pub actor: String,
    pub ts: i64,
    pub deps: Vec<String>,
    pub target: Option<String>,
    pub card: Option<ContactCard>,
    pub name: Option<String>,
    pub sig: String,
    /// When a device of the actor's account signed it (not the account key): the account-signed device list that
    /// vouches for that device. Not part of the event id or of what is signed.
    pub devices: Option<DeviceList>,
}

fn card_body(c: &ContactCard) -> Value {
    let mut o = Map::new();
    o.insert("v".into(), json!(1));
    o.insert("sign".into(), json!(c.sign));
    o.insert("dh".into(), json!(c.dh));
    o.insert("proof".into(), json!(c.proof));
    if let Some(n) = &c.name {
        o.insert("name".into(), json!(n));
    }
    Value::Object(o)
}

/// The text that is hashed and signed: canonical JSON of every field but the id and signature, with `deps` sorted.
fn body(e: &GroupEvent, group_id: &str) -> Result<String, CryptoError> {
    let mut deps = e.deps.clone();
    deps.sort_by(|a, b| cmp_utf16(a, b));
    let mut o = Map::new();
    o.insert("v".into(), json!(1));
    o.insert("kind".into(), json!("group_event"));
    o.insert("groupId".into(), json!(group_id));
    o.insert("type".into(), json!(e.kind.as_str()));
    o.insert("actor".into(), json!(e.actor));
    o.insert("ts".into(), json!(e.ts));
    o.insert("deps".into(), json!(deps));
    if let Some(t) = &e.target {
        o.insert("target".into(), json!(t));
    }
    if let Some(c) = &e.card {
        o.insert("card".into(), card_body(c));
    }
    if let Some(n) = &e.name {
        o.insert("name".into(), json!(n));
    }
    canonical_json(&Value::Object(o))
}

fn event_id(e: &GroupEvent, group_id: &str) -> Result<String, CryptoError> {
    Ok(sha256_hex(body(e, group_id)?.as_bytes()))
}

/// What the signature covers: the body, and for a `create` also the event id (which is the group id).
fn signed_text(e: &GroupEvent) -> Result<Vec<u8>, CryptoError> {
    let b = body(e, &e.group_id)?;
    Ok(if e.kind == EventType::Create {
        format!("{b}|{}", e.event_id)
    } else {
        b
    }
    .into_bytes())
}

/// What to write.
#[derive(Debug, Clone)]
pub struct NewEvent {
    pub group_id: String,
    pub kind: EventType,
    pub actor: String,
    pub ts: i64,
    pub deps: Vec<String>,
    pub target: Option<String>,
    pub card: Option<ContactCard>,
    pub name: Option<String>,
}

/// Sign an event as `identity` (the account key). A `create` event's id becomes the group id.
pub fn sign_group_event(identity: &Identity, new: NewEvent) -> Result<GroupEvent, CryptoError> {
    let uid = identity.uid()?;
    sign_group_event_as(&Author::account(&uid, identity), new)
}

/// Sign an event as `author`: the account key, or one of its devices (the event then carries the account's list).
pub fn sign_group_event_as(author: &Author<'_>, new: NewEvent) -> Result<GroupEvent, CryptoError> {
    let mut deps = new.deps;
    deps.sort_by(|a, b| cmp_utf16(a, b));
    let mut e = GroupEvent {
        event_id: String::new(),
        group_id: if new.kind == EventType::Create {
            String::new()
        } else {
            new.group_id
        },
        kind: new.kind,
        actor: new.actor,
        ts: new.ts,
        deps,
        target: new.target,
        card: new.card,
        name: new.name,
        sig: String::new(),
        devices: author.list.cloned(),
    };
    e.event_id = event_id(&e, &e.group_id)?;
    if e.kind == EventType::Create {
        e.group_id = e.event_id.clone();
    }
    e.sig = codec::encode(&author.sign(&signed_text(&e)?));
    Ok(e)
}

impl GroupEvent {
    pub fn to_value(&self) -> Value {
        let mut o = Map::new();
        o.insert("v".into(), json!(1));
        o.insert("kind".into(), json!("group_event"));
        o.insert("eventId".into(), json!(self.event_id));
        o.insert("groupId".into(), json!(self.group_id));
        o.insert("type".into(), json!(self.kind.as_str()));
        o.insert("actor".into(), json!(self.actor));
        o.insert("ts".into(), json!(self.ts));
        o.insert("deps".into(), json!(self.deps));
        if let Some(t) = &self.target {
            o.insert("target".into(), json!(t));
        }
        if let Some(c) = &self.card {
            o.insert("card".into(), card_body(c));
        }
        if let Some(n) = &self.name {
            o.insert("name".into(), json!(n));
        }
        o.insert("sig".into(), json!(self.sig));
        if let Some(list) = &self.devices {
            if let Ok(v) = serde_json::to_value(list) {
                o.insert("devices".into(), v);
            }
        }
        Value::Object(o)
    }

    /// The same shape test `isGroupEventShape` applies, plus a whole-number timestamp. `None` if anything is off.
    pub fn from_value(value: &Value) -> Option<Self> {
        let o = value.as_object()?;
        if o.get("v")?.as_u64()? != 1 || o.get("kind")?.as_str()? != "group_event" {
            return None;
        }
        let event_id = o.get("eventId")?.as_str()?;
        if event_id.len() != 64
            || !event_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        let group_id = o.get("groupId")?.as_str()?.to_owned();
        let actor = o.get("actor")?.as_str()?.to_owned();
        if actor.is_empty() {
            return None;
        }
        let kind = EventType::parse(o.get("type")?.as_str()?)?;
        let ts = privcord_domain::message::parse_timestamp_any(o.get("ts")?)?;
        let deps_v = o.get("deps")?.as_array()?;
        if deps_v.len() > MAX_DEPS {
            return None;
        }
        let deps: Vec<String> = deps_v
            .iter()
            .map(|d| d.as_str().map(str::to_owned))
            .collect::<Option<_>>()?;
        let target = match o.get("target") {
            None => None,
            Some(t) => Some(t.as_str()?.to_owned()),
        };
        let name = match o.get("name") {
            None => None,
            Some(n) => {
                let n = n.as_str()?;
                if n.is_empty() || utf16_len(n) > MAX_GROUP_NAME {
                    return None;
                }
                Some(n.to_owned())
            }
        };
        let sig = o.get("sig")?.as_str()?.to_owned();
        let devices = match o.get("devices") {
            None => None,
            Some(d) => Some(serde_json::from_value::<DeviceList>(d.clone()).ok()?),
        };
        let card = match o.get("card") {
            None => None,
            Some(c) => Some(card_from_value(c)?),
        };
        if matches!(kind, EventType::Add | EventType::Remove)
            && target.as_deref().is_none_or(str::is_empty)
        {
            return None;
        }
        if matches!(kind, EventType::Create | EventType::Add) && card.is_none() {
            return None;
        }
        if matches!(kind, EventType::Create | EventType::Rename) && name.is_none() {
            return None;
        }
        Some(Self {
            event_id: event_id.to_owned(),
            group_id,
            kind,
            actor,
            ts,
            deps,
            target,
            card,
            name,
            sig,
            devices,
        })
    }
}

/// A card as it appears inside an event: shape only here; the proof is checked when the event is folded.
fn card_from_value(v: &Value) -> Option<ContactCard> {
    let o = v.as_object()?;
    if o.get("v")?.as_u64()? != 1 {
        return None;
    }
    Some(ContactCard {
        sign: PublicJwk::from_value(o.get("sign")?)?,
        dh: PublicJwk::from_value(o.get("dh")?)?,
        proof: o.get("proof")?.as_str()?.to_owned(),
        name: match o.get("name") {
            None => None,
            Some(n) => Some(n.as_str()?.to_owned()),
        },
    })
}

fn card_is_valid(card: &ContactCard, expected_uid: &str) -> bool {
    verify_identity_proof(&card.sign, &card.dh, &card.proof)
        && uid_from_keys(&card.sign, &card.dh).is_ok_and(|u| u.as_str() == expected_uid)
}

fn signature_valid(e: &GroupEvent, signer: &PublicJwk) -> bool {
    let (Some(sig), Ok(text)) = (codec::decode(&e.sig), signed_text(e)) else {
        return false;
    };
    verify_signature(signer, &sig, &text)
}

fn id_matches(e: &GroupEvent) -> bool {
    let group_id = if e.kind == EventType::Create {
        ""
    } else {
        e.group_id.as_str()
    };
    event_id(e, group_id)
        .is_ok_and(|id| id == e.event_id && (e.kind != EventType::Create || e.group_id == id))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddStatus {
    Applied,
    Buffered,
    Duplicate,
    Invalid,
}

impl AddStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Buffered => "buffered",
            Self::Duplicate => "duplicate",
            Self::Invalid => "invalid",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Admin,
    Member,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub uid: String,
    pub card: ContactCard,
    pub role: Role,
    pub added_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupState {
    pub group_id: String,
    pub name: String,
    pub created_by: String,
    pub members: BTreeMap<String, Member>,
}

/// All the events of one group and the state they fold to.
#[derive(Debug, Clone)]
pub struct GroupLog {
    group_id: String,
    events: HashMap<String, GroupEvent>,
    pending: HashMap<String, GroupEvent>,
    sig_cache: HashMap<(String, String), bool>,
    current: Option<GroupState>,
    valid: BTreeSet<String>,
    /// Set while saved or imported events are put back (`restore`): those are kept as they were stored, signed or not,
    /// so a legacy group whose events no longer verify can still be offered to be made again. Only events that arrive
    /// from others go through the signature and room checks of `admit`.
    restoring: bool,
}

impl GroupLog {
    pub fn new(group_id: &str) -> Self {
        Self {
            group_id: group_id.to_owned(),
            events: HashMap::new(),
            pending: HashMap::new(),
            sig_cache: HashMap::new(),
            current: None,
            valid: BTreeSet::new(),
            restoring: false,
        }
    }

    /// Puts back an event that was saved here before (or comes from a backup): as `add`, without the checks on who signed
    /// it and how many events its actor has. The fold still ignores what does not verify.
    pub fn restore(&mut self, event: &Value) -> AddStatus {
        self.restoring = true;
        let status = self.add(event);
        self.restoring = false;
        status
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
    pub fn state(&self) -> Option<&GroupState> {
        self.current.as_ref()
    }
    pub fn has(&self, id: &str) -> bool {
        self.events.contains_key(id)
    }
    /// Did this event take effect (was it allowed), as opposed to merely being stored?
    pub fn is_effective(&self, id: &str) -> bool {
        self.valid.contains(id)
    }

    /// Events nobody has built on yet.
    pub fn heads(&self) -> Vec<String> {
        let referenced: BTreeSet<&String> =
            self.events.values().flat_map(|e| e.deps.iter()).collect();
        let mut out: Vec<String> = self
            .events
            .keys()
            .filter(|id| !referenced.contains(id))
            .cloned()
            .collect();
        out.sort_by(|a, b| cmp_utf16(a, b));
        out
    }

    /// What a new event builds on: the heads among the events that took effect (building on an event is what anchors
    /// a removed device's change, so one that did not count is not built on). Falls back to every head when none took
    /// effect.
    pub fn build_on(&self) -> Vec<String> {
        let referenced: BTreeSet<&String> = self
            .events
            .values()
            .filter(|e| self.valid.contains(&e.event_id))
            .flat_map(|e| e.deps.iter())
            .collect();
        let mut out: Vec<String> = self
            .valid
            .iter()
            .filter(|id| !referenced.contains(id))
            .cloned()
            .collect();
        if out.is_empty() {
            return self.heads();
        }
        out.sort_by(|a, b| cmp_utf16(a, b));
        out
    }

    pub fn all(&self) -> Vec<GroupEvent> {
        self.order()
    }

    /// What we have that they do not (given the ids they have).
    pub fn missing_for<'a>(&self, theirs: impl IntoIterator<Item = &'a str>) -> Vec<GroupEvent> {
        let have: BTreeSet<&str> = theirs.into_iter().collect();
        self.order()
            .into_iter()
            .filter(|e| !have.contains(e.event_id.as_str()))
            .collect()
    }

    /// For `uid`, who is no longer a member: the last effective removal of them and the events it builds on, minus the
    /// ids they have. Empty if they were never in (or have all of it).
    pub fn removal_of<'a>(
        &self,
        uid: &str,
        theirs: impl IntoIterator<Item = &'a str>,
    ) -> Vec<GroupEvent> {
        let order = self.order();
        let Some(remove) = order.iter().rev().find(|e| {
            e.kind == EventType::Remove
                && e.target.as_deref() == Some(uid)
                && self.valid.contains(&e.event_id)
        }) else {
            return Vec::new();
        };
        let mut wanted = self.ancestors_of(std::iter::once(&remove.event_id));
        wanted.insert(remove.event_id.clone());
        for id in theirs {
            wanted.remove(id);
        }
        order
            .into_iter()
            .filter(|e| wanted.contains(&e.event_id))
            .collect()
    }

    /// Events waiting on others that we do not have yet.
    pub fn missing_deps(&self) -> Vec<String> {
        let mut out = BTreeSet::new();
        for e in self.pending.values() {
            for d in &e.deps {
                if !self.events.contains_key(d) && !self.pending.contains_key(d) {
                    out.insert(d.clone());
                }
            }
        }
        out.into_iter().collect()
    }

    pub fn add(&mut self, event: &Value) -> AddStatus {
        let Some(e) = GroupEvent::from_value(event) else {
            return AddStatus::Invalid;
        };
        if e.group_id != self.group_id {
            return AddStatus::Invalid;
        }
        if let Some(stored) = self.events.get(&e.event_id) {
            // The id does not cover the signature: a copy with a broken signature, relayed first by anyone, must not
            // shadow the genuine one forever. Take another copy of an event that had no effect if it then takes effect.
            if stored.sig == e.sig || self.valid.contains(&e.event_id) || !id_matches(&e) {
                return AddStatus::Duplicate;
            }
            let id = e.event_id.clone();
            let old = self.events.insert(id.clone(), e);
            self.refold();
            if self.valid.contains(&id) {
                return AddStatus::Applied;
            }
            if let Some(old) = old {
                self.events.insert(id, old);
            }
            self.refold();
            return AddStatus::Duplicate;
        }
        if self.pending.contains_key(&e.event_id) {
            return AddStatus::Duplicate;
        }
        if !id_matches(&e) {
            return AddStatus::Invalid;
        }
        if e.kind != EventType::Create && e.deps.is_empty() {
            return AddStatus::Invalid;
        }
        if e.deps.iter().any(|d| !self.events.contains_key(d)) {
            if self.pending.len() >= MAX_PENDING_EVENTS {
                return AddStatus::Invalid;
            }
            self.pending.insert(e.event_id.clone(), e);
            return AddStatus::Buffered;
        }
        if !self.admit(&e) {
            return AddStatus::Invalid;
        }
        self.events.insert(e.event_id.clone(), e);
        self.drain_pending();
        self.refold();
        AddStatus::Applied
    }

    /// Whether to store `e`, whose dependencies are all stored: it must be signed for its actor (by the account key or a
    /// device on the list it carries; whether that device still counted is for the fold to decide), and the actor must
    /// have room. Checked only once the dependencies are here, because the actor's card is among them: an honest author
    /// always builds on the event that added them.
    fn admit(&mut self, e: &GroupEvent) -> bool {
        if self.restoring {
            return self.events.len() < MAX_EVENTS_PER_GROUP;
        }
        if !self.signed_for_actor(e) {
            return false;
        }
        let creator = self.events.get(&self.group_id).map(|c| c.actor.as_str());
        if e.kind == EventType::Create || creator == Some(e.actor.as_str()) {
            return self.events.len() < MAX_EVENTS_PER_GROUP;
        }
        let has_room = self.events.len() < MAX_EVENTS_PER_GROUP - CREATOR_RESERVE;
        if has_room
            && self.events.values().filter(|x| x.actor == e.actor).count() < MAX_EVENTS_PER_ACTOR
        {
            return true;
        }
        // An event the creator's own (signed) pending event builds on is always welcome: otherwise a removal could wait
        // for ever on an event this device dropped for its author's budget.
        if self.needed_by_creator().contains(&e.event_id) {
            return self.events.len() < MAX_EVENTS_PER_GROUP;
        }
        if !has_room {
            return false;
        }
        // Over budget: keep the events with the lowest ids, whatever order they arrived in, so that every device keeps the
        // same ones. Only a latest event (nothing builds on it) can make room, and never one `e` itself builds on.
        let built_on: BTreeSet<&str> = self
            .events
            .values()
            .chain(self.pending.values())
            .flat_map(|x| x.deps.iter().map(String::as_str))
            .collect();
        let victim = self
            .events
            .values()
            .filter(|x| {
                x.actor == e.actor
                    && !built_on.contains(x.event_id.as_str())
                    && !e.deps.contains(&x.event_id)
            })
            .map(|x| x.event_id.clone())
            .max();
        match victim {
            Some(id) if id > e.event_id => {
                self.events.remove(&id);
                true
            }
            _ => false,
        }
    }

    /// Whether `e` is signed for its actor: by the account key or a device on the list it carries (whether that device
    /// still counted is for the fold to decide). The actor's card is among the events it builds on; the creator's is
    /// the first event.
    fn signed_for_actor(&mut self, e: &GroupEvent) -> bool {
        let card = if e.kind == EventType::Create {
            e.card.clone().filter(|c| card_is_valid(c, &e.actor))
        } else {
            self.events
                .values()
                .filter(|x| match x.kind {
                    EventType::Create => x.actor == e.actor,
                    EventType::Add => x.target.as_deref() == Some(e.actor.as_str()),
                    _ => false,
                })
                .filter_map(|x| x.card.as_ref())
                .find(|c| card_is_valid(c, &e.actor))
                .cloned()
        };
        let Some(card) = card else {
            return false;
        };
        self.cached_sig(e, &card.sign)
            || e.devices.as_ref().is_some_and(|list| {
                list.account == e.actor
                    && list.verify(&card.sign, &card.dh).is_ok()
                    && list.active().any(|d| self.cached_sig(e, &d.sign))
            })
    }

    /// The ids the creator's buffered events are waiting for, directly or through other buffered events. Only events
    /// really signed by the creator count, so nobody can name ids of their own in a forged one to skip their budget.
    fn needed_by_creator(&mut self) -> BTreeSet<String> {
        let mut needed = BTreeSet::new();
        let Some(creator) = self.events.get(&self.group_id).map(|c| c.actor.clone()) else {
            return needed;
        };
        let theirs: Vec<GroupEvent> = self
            .pending
            .values()
            .filter(|p| p.actor == creator)
            .cloned()
            .collect();
        // Remembered per event: a member can fill the buffer with events that claim to be the creator's, and checking
        // each of them again (an identity proof and a signature) at every arrival made a flood take minutes.
        let mut todo = Vec::new();
        for p in theirs {
            let k = (p.event_id.clone(), format!("creator.{}", p.sig));
            let ok = match self.sig_cache.get(&k) {
                Some(hit) => *hit,
                None => {
                    let ok = self.signed_for_actor(&p);
                    if self.sig_cache.len() >= 4096 {
                        self.sig_cache.clear();
                    }
                    self.sig_cache.insert(k, ok);
                    ok
                }
            };
            if ok {
                todo.push(p);
            }
        }
        while let Some(p) = todo.pop() {
            for d in &p.deps {
                if !self.events.contains_key(d) && needed.insert(d.clone()) {
                    if let Some(q) = self.pending.get(d) {
                        todo.push(q.clone());
                    }
                }
            }
        }
        needed
    }

    fn drain_pending(&mut self) {
        loop {
            let ready: Vec<String> = self
                .pending
                .iter()
                .filter(|(_, e)| e.deps.iter().all(|d| self.events.contains_key(d)))
                .map(|(id, _)| id.clone())
                .collect();
            if ready.is_empty() {
                return;
            }
            for id in ready {
                if let Some(e) = self.pending.remove(&id) {
                    if self.admit(&e) {
                        self.events.insert(id, e);
                    }
                }
            }
        }
    }

    /// Dependencies first; among events that could go next, removals before the rest, then by id. Every device
    /// computes the same order, which is what makes the result the same everywhere.
    fn order(&self) -> Vec<GroupEvent> {
        let mut indeg: HashMap<&str, usize> = HashMap::new();
        let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
        for e in self.events.values() {
            indeg.insert(&e.event_id, e.deps.len());
            for d in &e.deps {
                children.entry(d.as_str()).or_default().push(&e.event_id);
            }
        }
        // A heap, not a re-sort at every step: with thousands of events a re-sort per pop took minutes.
        #[derive(PartialEq, Eq)]
        struct Next<'a>(u8, &'a str);
        impl Ord for Next<'_> {
            fn cmp(&self, o: &Self) -> std::cmp::Ordering {
                // BinaryHeap pops the largest, so the order is reversed.
                o.0.cmp(&self.0).then_with(|| cmp_utf16(o.1, self.1))
            }
        }
        impl PartialOrd for Next<'_> {
            fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(o))
            }
        }
        let next = |id: &'_ str| -> Option<Next<'_>> {
            let e = self.events.get_key_value(id)?;
            Some(Next(u8::from(e.1.kind != EventType::Remove), e.0.as_str()))
        };
        let mut ready: std::collections::BinaryHeap<Next<'_>> = indeg
            .iter()
            .filter(|(_, n)| **n == 0)
            .filter_map(|(id, _)| next(id))
            .collect();
        let mut out = Vec::new();
        while let Some(Next(_, id)) = ready.pop() {
            if let Some(e) = self.events.get(id) {
                out.push(e.clone());
            }
            for c in children.get(id).into_iter().flatten() {
                if let Some(n) = indeg.get_mut(c) {
                    *n = n.saturating_sub(1);
                    if *n == 0 {
                        if let Some(x) = next(c) {
                            ready.push(x);
                        }
                    }
                }
            }
        }
        out
    }

    fn cached_sig(&mut self, e: &GroupEvent, key: &PublicJwk) -> bool {
        let k = (e.event_id.clone(), format!("{}.{}.{}", key.x, key.y, e.sig));
        if let Some(hit) = self.sig_cache.get(&k) {
            return *hit;
        }
        let ok = signature_valid(e, key);
        // A hostile member could add many variants of one event: the cache is a speed-up, not a record, so it stays small.
        if self.sig_cache.len() >= 4096 {
            self.sig_cache.clear();
        }
        self.sig_cache.insert(k, ok);
        ok
    }

    /// The newest device list of `actor`'s account carried by any event in this log (checked against their card). Every
    /// member holds the same events once in step, so every member reaches the same answer.
    fn newest_list(&self, actor: &str, card: &ContactCard) -> Option<DeviceList> {
        self.events
            .values()
            .filter(|e| e.actor == actor)
            .filter_map(|e| e.devices.as_ref())
            .filter(|l| l.account == actor && l.verify(&card.sign, &card.dh).is_ok())
            .max_by_key(|l| l.version)
            .cloned()
    }

    /// Whether `e` was signed for its actor (whose card is `card`): by the account key, or by a device on the list the
    /// event carries. A device that the newest list in the log has removed counts only for events dated before its
    /// removal, and only for events something else in the log built on (`anchored`): a removed device that kept its
    /// key could otherwise date new changes before its removal. Events signed by a removed device go in `by_removed`.
    fn verify_sig(
        &mut self,
        e: &GroupEvent,
        card: &ContactCard,
        newest: &mut HashMap<String, Option<DeviceList>>,
        anchored: &BTreeSet<String>,
        by_removed: &mut BTreeSet<String>,
    ) -> bool {
        if self.cached_sig(e, &card.sign) {
            return true;
        }
        let Some(list) = e.devices.clone() else {
            return false;
        };
        if list.account != e.actor || list.verify(&card.sign, &card.dh).is_err() {
            return false;
        }
        let Some(device) = list
            .active()
            .find(|d| self.cached_sig(e, &d.sign))
            .map(|d| d.id.clone())
        else {
            return false;
        };
        let latest = newest
            .entry(e.actor.clone())
            .or_insert_with(|| self.newest_list(&e.actor, card))
            .clone();
        let removed_at = latest
            .as_ref()
            .and_then(|l| l.get(&device))
            .and_then(|d| d.removed_at);
        match removed_at {
            None => true,
            Some(r) => {
                by_removed.insert(e.event_id.clone());
                e.ts < r && anchored.contains(&e.event_id)
            }
        }
    }

    /// Folds the log until the events anchored by others settle: an event of a removed device counts once an event
    /// that counts, and is not itself a removed device's, builds on it (directly or through others). Every member holds
    /// the same events and so reaches the same result.
    fn refold(&mut self) {
        let mut anchored = BTreeSet::new();
        for _ in 0..MAX_ANCHOR_ROUNDS {
            let (state, valid, by_removed) = self.fold(&anchored);
            let next = self.ancestors_of(valid.difference(&by_removed));
            self.current = state;
            self.valid = valid;
            if next == anchored {
                return;
            }
            anchored = next;
        }
    }

    /// Every event that `from` builds on, directly or through others.
    fn ancestors_of<'a>(&self, from: impl Iterator<Item = &'a String>) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut todo: Vec<String> = from
            .filter_map(|id| self.events.get(id))
            .flat_map(|e| e.deps.iter().cloned())
            .collect();
        while let Some(id) = todo.pop() {
            if out.insert(id.clone()) {
                if let Some(e) = self.events.get(&id) {
                    todo.extend(e.deps.iter().cloned());
                }
            }
        }
        out
    }

    fn fold(
        &mut self,
        anchored: &BTreeSet<String>,
    ) -> (Option<GroupState>, BTreeSet<String>, BTreeSet<String>) {
        let mut state: Option<GroupState> = None;
        let mut valid = BTreeSet::new();
        let mut by_removed = BTreeSet::new();
        let mut newest: HashMap<String, Option<DeviceList>> = HashMap::new();
        for e in self.order() {
            if e.kind == EventType::Create {
                let Some(card) = e.card.as_ref() else {
                    continue;
                };
                if state.is_some() || !e.deps.is_empty() || e.group_id != e.event_id {
                    continue;
                }
                if !card_is_valid(card, &e.actor)
                    || !self.verify_sig(&e, card, &mut newest, anchored, &mut by_removed)
                {
                    continue;
                }
                let mut members = BTreeMap::new();
                members.insert(
                    e.actor.clone(),
                    Member {
                        uid: e.actor.clone(),
                        card: card.clone(),
                        role: Role::Admin,
                        added_by: e.actor.clone(),
                    },
                );
                state = Some(GroupState {
                    group_id: e.group_id.clone(),
                    name: e.name.clone().unwrap_or_default(),
                    created_by: e.actor.clone(),
                    members,
                });
                valid.insert(e.event_id.clone());
                continue;
            }
            let Some(s) = state.as_mut() else { continue };
            let Some(author) = s.members.get(&e.actor).cloned() else {
                continue;
            };
            if !self.verify_sig(&e, &author.card, &mut newest, anchored, &mut by_removed) {
                continue;
            }
            let target = e.target.clone().unwrap_or_default();
            match e.kind {
                EventType::Add => {
                    let Some(card) = e.card.as_ref() else {
                        continue;
                    };
                    if !card_is_valid(card, &target) {
                        continue;
                    }
                    // Hard size limit. The fold order is deterministic, so every replica drops the same overflow adds.
                    if !s.members.contains_key(&target) && s.members.len() >= MAX_GROUP_MEMBERS {
                        continue;
                    }
                    s.members.entry(target.clone()).or_insert_with(|| Member {
                        uid: target.clone(),
                        card: card.clone(),
                        role: Role::Member,
                        added_by: e.actor.clone(),
                    });
                    valid.insert(e.event_id.clone());
                }
                EventType::Remove => {
                    let self_leave = e.actor == target;
                    if (!self_leave && author.role != Role::Admin)
                        || !s.members.contains_key(&target)
                    {
                        continue;
                    }
                    s.members.remove(&target);
                    valid.insert(e.event_id.clone());
                }
                EventType::Rename => {
                    if author.role != Role::Admin {
                        continue;
                    }
                    s.name = e.name.clone().unwrap_or_default();
                    valid.insert(e.event_id.clone());
                }
                EventType::Create => {}
            }
        }
        (state, valid, by_removed)
    }
}
