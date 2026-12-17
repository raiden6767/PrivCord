//! Emergency deletion: the engine's side of the kill-switch plans (`killswitch.ts`, `KillSwitch.kt`).
//!
//! The platform stops its own services and deletes its own files; the engine erases everything it holds, step by step,
//! and reports truthfully what happened. A report is saved after every step so a crash is visible on restart.

use super::{Core, StorageOp};
use crate::api::EngineEvent;
use privcord_domain::{
    killswitch::{
        planned_steps, run_kill_switch, KillSwitchExecutor, KillSwitchMode, KillSwitchReport,
        KillSwitchScope, PlanStep, StepResult, StepStatus,
    },
    link_policy::LivenessMonitor,
    mesh::MeshNode,
    ConversationId, UserId,
};
use privcord_ports::EraseScope;
use serde_json::{json, Value};

const KV_REPORT: &str = "killswitch.report";

fn status_str(s: StepStatus) -> &'static str {
    match s {
        StepStatus::Erased => "erased",
        StepStatus::Skipped => "skipped",
        StepStatus::Failed => "failed",
    }
}

fn report_to_json(r: &KillSwitchReport) -> Value {
    json!({
        "version": 1,
        "scope": if r.scope == KillSwitchScope::Application { "application" } else { "conversation" },
        "target": r.target,
        "mode": if r.mode == KillSwitchMode::LocalOnly { "local-only" } else { "local-plus-session-state" },
        "startedAt": r.started_at,
        "finishedAt": r.finished_at,
        "steps": r.steps.iter().map(|s| json!({
            "stepId": s.step_id, "status": status_str(s.status), "details": s.details,
        })).collect::<Vec<_>>(),
    })
}

fn report_from_json(v: &Value) -> Option<KillSwitchReport> {
    let o = v.as_object()?;
    let steps = o
        .get("steps")?
        .as_array()?
        .iter()
        .map(|s| {
            Some(StepResult {
                step_id: s.get("stepId")?.as_str()?.to_owned(),
                status: match s.get("status")?.as_str()? {
                    "erased" => StepStatus::Erased,
                    "skipped" => StepStatus::Skipped,
                    "failed" => StepStatus::Failed,
                    _ => return None,
                },
                details: s.get("details").and_then(Value::as_str).map(str::to_owned),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(KillSwitchReport {
        scope: if o.get("scope")?.as_str()? == "application" {
            KillSwitchScope::Application
        } else {
            KillSwitchScope::Conversation
        },
        target: o.get("target").and_then(Value::as_str).map(str::to_owned),
        mode: if o.get("mode")?.as_str()? == "local-only" {
            KillSwitchMode::LocalOnly
        } else {
            KillSwitchMode::LocalPlusSessionState
        },
        started_at: o.get("startedAt")?.as_i64()?,
        finished_at: o.get("finishedAt").and_then(Value::as_i64),
        steps,
    })
}

struct Wipe<'a> {
    core: &'a mut Core,
    scope: KillSwitchScope,
    conversation: Option<ConversationId>,
}

type StepOutcome = Result<(StepStatus, Option<String>), String>;

impl Wipe<'_> {
    fn storage(&mut self, op: StorageOp) -> StepOutcome {
        self.core
            .ports
            .storage
            .apply(&[op])
            .map(|()| (StepStatus::Erased, None))
            .map_err(|e| e.to_string())
    }

    fn peer_of(&self) -> Option<UserId> {
        match &self.conversation {
            Some(ConversationId::Direct(u)) => Some(u.clone()),
            _ => None,
        }
    }

    fn forget_messages_where(&mut self, keep: impl Fn(&ConversationId) -> bool) {
        self.core.messages.retain(|m| keep(&m.conversation));
        let present: std::collections::HashSet<_> = self
            .core
            .messages
            .iter()
            .map(|(id, _)| id.clone())
            .collect();
        self.core.reactions.retain(|id, _| present.contains(id));
        self.core.deleted.retain(|id| present.contains(id));
        let alive = |id: &privcord_domain::MessageId, core: &Core| core.messages.contains_key(id);
        let ids: Vec<_> = self
            .core
            .outbox
            .iter()
            .filter(|o| !alive(&o.message_id, self.core))
            .map(|o| o.message_id.clone())
            .collect();
        self.core.outbox.retain(|o| !ids.contains(&o.message_id));
    }

    fn app_step(&mut self, id: &str) -> StepOutcome {
        match id {
            "network.shutdown" => {
                let peers: Vec<UserId> = self.core.peers.keys().cloned().collect();
                for p in &peers {
                    self.core.link_down(p);
                    self.core.ports.transport.close(p);
                }
                self.core.mesh = MeshNode::default();
                self.core.stop_invite();
                self.core.clear_answer();
                Ok((StepStatus::Erased, None))
            }
            "services.stop" => Ok((
                StepStatus::Skipped,
                Some(
                    "The engine runs no background service of its own; the app stops its own."
                        .into(),
                ),
            )),
            "transfers.cancel" => {
                for p in self.core.peers.values_mut() {
                    p.files.clear();
                }
                self.core.drop_all_partials();
                Ok((StepStatus::Erased, None))
            }
            "messages.erase" => {
                let r = self.storage(StorageOp::Erase(EraseScope::Messages));
                self.core.drop_all_partials();
                if r.is_ok() {
                    self.core.messages.clear();
                    self.core.outbox.clear();
                    self.core.reactions.clear();
                    self.core.deleted.clear();
                }
                r
            }
            "contacts.erase" => {
                let r = self.storage(StorageOp::Erase(EraseScope::Contacts));
                if r.is_ok() {
                    self.core.contacts.clear();
                    self.core.peers.clear();
                    self.core.groups = None;
                    self.core.channels.clear();
                }
                r
            }
            "attachments.erase" => {
                self.core.drop_all_partials();
                self.storage(StorageOp::Erase(EraseScope::Files))
            }
            "queues.erase" => {
                let r = self.storage(StorageOp::Erase(EraseScope::Outbox));
                if r.is_ok() {
                    self.core.outbox.clear();
                    self.core.mesh = MeshNode::default();
                }
                r
            }
            "keys.erase" => {
                let r = self
                    .core
                    .ports
                    .secure
                    .delete_identity()
                    .map(|()| (StepStatus::Erased, None))
                    .map_err(|e| e.to_string());
                if r.is_ok() {
                    self.core.identity = None;
                    self.core.uid = None;
                    self.core.groups = None;
                    // The account as a whole: its public keys, this device's place in it, its sync state.
                    self.core.account = None;
                    self.core.device_id = None;
                    self.core.device_list = None;
                    self.core.sync = None;
                    self.core.link = None;
                }
                r
            }
            "database.erase" => self.storage(StorageOp::Erase(EraseScope::All)),
            "settings.erase" => {
                self.core.group_only = false;
                self.core.display_name = None;
                self.core.muted.clear();
                self.core.channels.clear();
                self.core.invites = super::invites::InviteState::default();
                Ok((StepStatus::Erased, None))
            }
            _ => Err("unknown step".into()),
        }
    }

    fn conversation_step(&mut self, id: &str) -> StepOutcome {
        let Some(conv) = self.conversation.clone() else {
            return Err("no conversation".into());
        };
        match id {
            "conv.transfers.cancel" => {
                self.core.cancel_chat_transfers(&conv);
                Ok((StepStatus::Erased, None))
            }
            "conv.messages.erase" => {
                let ids: Vec<privcord_domain::MessageId> = self
                    .core
                    .messages
                    .iter()
                    .filter(|(_, m)| m.conversation == conv)
                    .map(|(id, _)| id.clone())
                    .collect();
                // Each message is also recorded as deleted, so the sync log and the next snapshot drop its text
                // instead of keeping (and uploading) it after the chat is gone from the screen.
                let mut ops: Vec<StorageOp> =
                    ids.iter().cloned().map(StorageOp::DeleteMessage).collect();
                ops.push(StorageOp::Erase(EraseScope::Conversation(conv.clone())));
                let r = self
                    .core
                    .ports
                    .storage
                    .apply(&ops)
                    .map(|()| (StepStatus::Erased, None))
                    .map_err(|e| e.to_string());
                if r.is_ok() {
                    self.core.forget_media(&ids);
                    self.core.forget_receipts(&ids);
                    if let Some(peer) = self.peer_of() {
                        self.core.forget_owed_reads(&peer);
                    }
                    self.forget_messages_where(|c| *c != conv);
                    // The half-written draft is this chat's text too (and it syncs to the other devices).
                    self.core.forget_draft(&conv.storage_key());
                    // A message scheduled for this chat would otherwise still go out later (and its text stay here).
                    let (group, target) = match &conv {
                        ConversationId::Direct(u) => (false, u.as_str()),
                        ConversationId::Group(g) => (true, g.as_str()),
                        ConversationId::Channel(_) => (false, ""),
                    };
                    let mut waiting = self.core.scheduled();
                    let before = waiting.len();
                    waiting.retain(|s| s.group != group || s.target != target);
                    if waiting.len() != before {
                        let _ = self.core.save_scheduled_list(&waiting);
                    }
                }
                r
            }
            "conv.session.erase" => match self.peer_of() {
                Some(u) => {
                    let addrs: Vec<UserId> = self
                        .core
                        .peers
                        .keys()
                        .filter(|a| Core::person_of(a) == u)
                        .cloned()
                        .collect();
                    for a in addrs {
                        self.core.link_down(&a);
                        self.core.ports.transport.close(&a);
                        if let Some(p) = self.core.peers.get_mut(&a) {
                            p.liveness = LivenessMonitor::new(0);
                            p.group_only = None;
                        }
                    }
                    Ok((StepStatus::Erased, None))
                }
                None => Ok((
                    StepStatus::Skipped,
                    Some("Only one-to-one chats have an encryption session.".into()),
                )),
            },
            _ => Err("unknown step".into()),
        }
    }
}

impl KillSwitchExecutor for Wipe<'_> {
    fn plan_steps(&self, mode: KillSwitchMode) -> Vec<PlanStep> {
        planned_steps(self.scope, mode)
    }

    fn perform_step(&mut self, step_id: &str) -> StepOutcome {
        match self.scope {
            KillSwitchScope::Application => self.app_step(step_id),
            KillSwitchScope::Conversation => self.conversation_step(step_id),
        }
    }

    fn persist_report(&mut self, report: &KillSwitchReport) {
        // Step ids and statuses only, never content: after a crash the next start can see how far it got.
        let _ = self.core.ports.storage.apply(&[StorageOp::SetKv {
            key: KV_REPORT.into(),
            value: report_to_json(report).to_string().into_bytes(),
        }]);
    }
}

impl Core {
    /// The report of the last emergency deletion that was started, if any.
    pub fn last_kill_switch_report(&self) -> Option<KillSwitchReport> {
        let bytes = self.ports.storage.kv(KV_REPORT).ok().flatten()?;
        report_from_json(&serde_json::from_slice(&bytes).ok()?)
    }

    /// Delete one chat here. With `erase_session` a one-to-one chat also forgets its secure session.
    pub fn kill_switch_conversation(
        &mut self,
        conversation: ConversationId,
        erase_session: bool,
    ) -> KillSwitchReport {
        let mode = if erase_session {
            KillSwitchMode::LocalPlusSessionState
        } else {
            KillSwitchMode::LocalOnly
        };
        let target = conversation.storage_key();
        let now = self.ports.clock.clone();
        let mut exec = Wipe {
            core: self,
            scope: KillSwitchScope::Conversation,
            conversation: Some(conversation),
        };
        let report = run_kill_switch(
            &mut exec,
            KillSwitchScope::Conversation,
            mode,
            Some(&target),
            None,
            &mut || now.now_ms(),
        );
        self.hub.publish(EngineEvent::Wiped);
        report
    }

    /// Erase everything this device holds. A report left unfinished by a crash is continued, not started over.
    pub fn kill_switch_app(&mut self) -> KillSwitchReport {
        let existing = self
            .last_kill_switch_report()
            .filter(|r| r.scope == KillSwitchScope::Application && r.finished_at.is_none());
        let now = self.ports.clock.clone();
        let mut exec = Wipe {
            core: self,
            scope: KillSwitchScope::Application,
            conversation: None,
        };
        let report = run_kill_switch(
            &mut exec,
            KillSwitchScope::Application,
            KillSwitchMode::LocalOnly,
            None,
            existing,
            &mut || now.now_ms(),
        );
        self.hub.publish(EngineEvent::Wiped);
        report
    }
}
