// SPDX-License-Identifier: AGPL-3.0-or-later
//! Mobile transports: bytes in, frozen deliveries out; host writes are acknowledged separately.
use crate::{actions, session::Session};
use serde_json::{Value, json};

#[cfg(not(target_arch = "wasm32"))]
pub use host::MobileHost;

#[cfg(not(target_arch = "wasm32"))]
mod host {
    use super::*;
    use crate::recovery::RecoveryStore;
    use std::path::PathBuf;

    struct Recovery {
        root: PathBuf,
        store: RecoveryStore,
        id: String,
        revision: Option<Value>,
    }

    /// Native host-owned recovery scope. Only platform configuration supplies a directory.
    pub struct MobileHost {
        pub session: Option<Session>,
        recovery: Option<Recovery>,
        status: Value,
    }

    impl Default for MobileHost {
        fn default() -> Self {
            Self::new()
        }
    }

    impl std::ops::Deref for MobileHost {
        type Target = Option<Session>;
        fn deref(&self) -> &Self::Target {
            &self.session
        }
    }

    impl MobileHost {
        pub const fn new() -> Self {
            Self {
                session: None,
                recovery: None,
                status: Value::Null,
            }
        }

        pub fn configure_recovery(&mut self, root: PathBuf) -> Value {
            if !root.is_absolute() {
                return json!({"error":"recovery directory must be an absolute host path"});
            }
            if let Some(recovery) = &self.recovery {
                return if recovery.root == root {
                    json!({"ok":true})
                } else {
                    json!({"error":"recovery directory is already configured"})
                };
            }
            let store = RecoveryStore::new(root.clone());
            let listed = store.list();
            self.recovery = Some(Recovery {
                root,
                store,
                id: RecoveryStore::new_id(),
                revision: None,
            });
            match listed {
                Ok(entries) => {
                    self.status = json!({"available":true});
                    let status = self.checkpoint();
                    json!({"ok":true,"recoveries":entries,"recovery":status})
                }
                Err(error) => {
                    self.status = json!({"error":error.to_string()});
                    json!({"error":error.to_string()})
                }
            }
        }

        pub fn open(&mut self, bytes: Vec<u8>) -> Value {
            let mut result = super::open(&mut self.session, bytes);
            result["recovery"] = self.checkpoint();
            result
        }

        pub fn checkpoint(&mut self) -> Value {
            let Some(recovery) = &mut self.recovery else {
                self.status = json!({"available":false});
                return self.status.clone();
            };
            let Some(session) = &self.session else {
                return self.status.clone();
            };
            let outcome = if session.is_dirty() {
                let revision = json!(irondocuments::command::revision(session.log()));
                if recovery.revision.as_ref() == Some(&revision) {
                    return self.status.clone();
                }
                recovery.store.checkpoint(&recovery.id, session).map(|()| {
                    recovery.revision = Some(revision.clone());
                    json!({"checkpointed":true,"id":recovery.id,"revision":revision})
                })
            } else if recovery.revision.is_some() {
                recovery.store.remove(&recovery.id).map(|()| {
                    recovery.revision = None;
                    recovery.id = RecoveryStore::new_id();
                    json!({"checkpointed":false,"saved":true})
                })
            } else {
                Ok(json!({"checkpointed":false}))
            };
            self.status = outcome.unwrap_or_else(|error| json!({"error":error.to_string()}));
            self.status.clone()
        }

        fn recovery_action(&mut self, action: &str, params: &Value) -> Value {
            let Some(recovery) = &mut self.recovery else {
                return json!({"error":"mobile recovery has not been configured by the host"});
            };
            if action == "list_recoveries" {
                return recovery
                    .store
                    .list()
                    .map(|entries| json!({"recoveries":entries}))
                    .unwrap_or_else(|error| json!({"error":error.to_string()}));
            }
            let Some(id) = params["id"].as_str() else {
                return json!({"error":"a recovery ID is required"});
            };
            if action == "discard_checkpoint" {
                return match recovery.store.remove(id) {
                    Ok(()) => {
                        if id == recovery.id {
                            recovery.revision = None;
                        }
                        self.status = json!({"discarded":id});
                        json!({"discarded":id})
                    }
                    Err(error) => json!({"error":error.to_string()}),
                };
            }
            if self.session.as_ref().is_some_and(Session::is_dirty) {
                return json!({"error":"save current changes before restoring recovery"});
            }
            match recovery.store.restore(id) {
                Ok(session) => {
                    self.session = Some(session);
                    recovery.id = RecoveryStore::new_id();
                    recovery.revision = None;
                    json!({"restored":id,"dirty":true})
                }
                Err(error) => json!({"error":error.to_string()}),
            }
        }

        pub fn execute(&mut self, action: &str, params: &Value) -> Value {
            if !params.is_object() {
                return json!({"error":"mobile action parameters must be a JSON object"});
            }
            if action == "capabilities" {
                return Self::capabilities();
            }
            if action == "recovery_status" {
                return self.status.clone();
            }
            if action == "checkpoint_recovery" {
                return self.checkpoint();
            }
            let mut result = if matches!(
                action,
                "list_recoveries" | "restore_checkpoint" | "discard_checkpoint"
            ) {
                self.recovery_action(action, params)
            } else {
                super::execute(&mut self.session, action, params)
            };
            // Discard is explicit; do not recreate the record in the same call.
            if action != "discard_checkpoint" {
                result["recovery"] = self.checkpoint();
            }
            result
        }

        pub fn capabilities() -> Value {
            let mut result = super::capabilities();
            for name in [
                "list_recoveries",
                "restore_checkpoint",
                "discard_checkpoint",
                "checkpoint_recovery",
                "recovery_status",
            ] {
                result["actions"].as_array_mut().unwrap().push(json!(name));
            }
            result["recovery"] = json!({"configuration":"platform supplies an app-private directory; agents cannot change the scope","restore_checkpoint":{"id":"recovery ID; dirty session replacement refused"},"discard_checkpoint":{"id":"recovery ID; open contents unchanged"},"automatic":"after actions and host background flush; saves clear only the current session checkpoint","limits":{"records":64,"payload_bytes":64*1024*1024,"store_bytes":128*1024*1024}});
            result
        }
    }
}

/// Choose this device's replica from `directory/replica`, minting it there
/// the first time. The platform passes a folder that is never backed up or
/// restored onto another device (Android's no-backup files, an iOS folder
/// excluded from backup), because two devices sharing a replica would mint
/// colliding operation ids. Until this succeeds the reader edits as replica 0.
#[cfg(not(target_arch = "wasm32"))]
pub fn configure_replica(directory: &std::path::Path) -> Value {
    match irondocuments::replica::load_or_mint(&directory.join("replica"))
        .and_then(crate::session::set_local_replica)
    {
        Ok(()) => json!({"replica":crate::session::local_replica().to_string()}),
        Err(error) => json!({"error":error}),
    }
}

pub fn open(session: &mut Option<Session>, bytes: Vec<u8>) -> Value {
    if session.as_ref().is_some_and(Session::is_dirty) {
        return json!({"ok":false,"error":"save current changes before opening another document"});
    }
    match Session::open(bytes) {
        Ok(opened) => {
            let result = json!({"ok":true,"title":opened.title(),"format":opened.format().id(),"pages":opened.page_count()});
            *session = Some(opened);
            result
        }
        Err(error) => json!({"ok":false,"error":error.to_string()}),
    }
}

pub fn execute(session: &mut Option<Session>, action: &str, params: &Value) -> Value {
    if !params.is_object() {
        return json!({"error":"mobile action parameters must be a JSON object"});
    }
    if action == "capabilities" {
        return capabilities();
    }
    if action == "save" && params.get("path").is_some() {
        return json!({"error":"mobile saves return delivery bytes; the host chooses the destination"});
    }
    actions::execute(
        session,
        if action == "save" {
            "prepare_save"
        } else {
            action
        },
        params,
    )
}

pub fn capabilities() -> Value {
    let mut result = crate::ontology::capabilities();
    if let Some(operations) = result["operations"].as_array_mut() {
        for operation in operations {
            if operation["name"] == "save" {
                *operation = json!({"name":"save","summary":"Prepare frozen native ADF bytes and a delivery token. Does not write a path or clear dirty state. Host must complete its write before acknowledge_save; cancel_save handles failed or cancelled delivery.","arguments":{},"returns":"token, revision, sha256, bytes, byte_count, acknowledgement_required"});
            }
        }
    }
    result["delivery"] = json!({"host":"mobile","acknowledgement_required":true,"legacy_byte_save":"prepares only; never clears dirty state"});
    result
}

/// Compatibility byte API. Size queries prepare once; fill calls copy that frozen delivery.
/// This never acknowledges persistence. New hosts use the token-bearing save action.
#[cfg(any(test, target_os = "android", target_os = "ios"))]
pub(crate) fn legacy_save(session: &mut Option<Session>, prepare: bool) -> Vec<u8> {
    let Some(session) = session.as_mut() else {
        return Vec::new();
    };
    if prepare {
        session
            .prepare_save()
            .map(|delivery| delivery.bytes)
            .unwrap_or_default()
    } else {
        session.pending_save_bytes().unwrap_or_default().to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn mobile_recovery_retains_edits_on_lock_failure_and_restores_history_across_hosts() {
        use crate::recovery::RecoveryStore;
        let root = std::env::temp_dir().join(RecoveryStore::new_id());
        let mut host = MobileHost::new();
        assert!(
            host.configure_recovery(root.clone())["ok"]
                .as_bool()
                .unwrap()
        );
        assert!(
            host.configure_recovery(root.join("other"))
                .get("error")
                .is_some()
        );
        host.open(b"# Original".to_vec());
        let edit = host.execute("insert_block", &json!({"markdown":"Checkpointed edit"}));
        assert!(edit.get("error").is_none());
        let original_id = edit["recovery"]["id"].as_str().unwrap().to_owned();
        let pending = host.execute("prepare_save", &json!({}));
        let lock = irondocuments::file_io::WriteGuard::acquire(&root.join("registry")).unwrap();
        let later = host.execute("insert_block", &json!({"markdown":"Later unsaved edit"}));
        assert!(later.get("error").is_none());
        assert!(later["recovery"].get("error").is_some());
        assert!(host.session.as_ref().unwrap().is_dirty());
        assert_eq!(
            host.session.as_ref().unwrap().pending_save_token(),
            pending["token"].as_str()
        );
        drop(lock);
        let mut reopened = MobileHost::new();
        reopened.configure_recovery(root.clone());
        let restored = reopened.execute("restore_checkpoint", &json!({"id":original_id}));
        assert!(restored.get("error").is_none(), "{restored}");
        let text = reopened.session.as_ref().unwrap().export("text").unwrap();
        assert!(text.contains("Checkpointed edit"));
        assert!(!text.contains("Later unsaved edit"));
        assert!(reopened.session.as_ref().unwrap().is_dirty());
        assert!(
            reopened
                .session
                .as_ref()
                .unwrap()
                .pending_save_token()
                .is_none()
        );
        let revision = reopened.execute("get_revision", &json!({}))["revision"].clone();
        let undone = reopened.execute("undo", &json!({"base_revision":revision}));
        assert!(undone.get("error").is_none(), "{undone}");
        assert!(
            !reopened
                .session
                .as_ref()
                .unwrap()
                .export("text")
                .unwrap()
                .contains("Checkpointed edit")
        );
        let revision = reopened.execute("get_revision", &json!({}))["revision"].clone();
        let redone = reopened.execute("redo", &json!({"base_revision":revision}));
        assert!(redone.get("error").is_none(), "{redone}");
        assert!(
            host.execute("checkpoint_recovery", &json!({}))["checkpointed"]
                .as_bool()
                .unwrap()
        );
        let delivery = reopened.execute("save", &json!({}));
        let ack = reopened.execute("acknowledge_save", &json!({"token":delivery["token"]}));
        assert!(ack.get("error").is_none());
        let entries = reopened.execute("list_recoveries", &json!({}));
        assert_eq!(entries["recoveries"].as_array().unwrap().len(), 1);
        assert_eq!(entries["recoveries"][0]["id"], original_id);
        let disk_path = root.join(format!("{original_id}.idrecover"));
        let mut corrupted = std::fs::read(&disk_path).unwrap();
        *corrupted.last_mut().unwrap() ^= 1;
        std::fs::write(&disk_path, corrupted).unwrap();
        let before = reopened.session.as_ref().unwrap().export("text").unwrap();
        assert!(
            reopened
                .execute("restore_checkpoint", &json!({"id":original_id}))
                .get("error")
                .is_some()
        );
        assert_eq!(
            reopened.session.as_ref().unwrap().export("text").unwrap(),
            before
        );
        assert!(
            reopened
                .execute("discard_checkpoint", &json!({"id":original_id}))
                .get("error")
                .is_none()
        );
        for entry in std::fs::read_dir(&root).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn mobile_recovery_can_discard_bad_headers_after_reconfiguration() {
        use crate::recovery::RecoveryStore;
        let root = std::env::temp_dir().join(RecoveryStore::new_id());
        let mut first = MobileHost::new();
        first.configure_recovery(root.clone());
        first.open(b"# Original".to_vec());
        let edit = first.execute("insert_block", &json!({"markdown":"Draft"}));
        let id = edit["recovery"]["id"].as_str().unwrap();
        std::fs::write(root.join(format!("{id}.idrecover")), b"Bad header").unwrap();
        let mut reopened = MobileHost::new();
        assert_eq!(reopened.configure_recovery(root.clone())["ok"], true);
        let listed = reopened.execute("list_recoveries", &json!({}));
        assert_eq!(listed["recoveries"][0]["id"], id);
        assert!(listed["recoveries"][0].get("error").is_some());
        assert!(
            reopened
                .execute("discard_checkpoint", &json!({"id":id}))
                .get("error")
                .is_none()
        );
        assert_eq!(
            reopened.execute("list_recoveries", &json!({}))["recoveries"],
            json!([])
        );
        assert!(
            reopened
                .execute(
                    "configure_recovery",
                    &json!({"directory":root.join("other")})
                )
                .get("error")
                .is_some()
        );
        for entry in std::fs::read_dir(&root).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn mobile_delivery_requires_acknowledgement_and_guards_open() {
        let mut session = None;
        assert_eq!(open(&mut session, b"# Original".to_vec())["ok"], true);
        let edit = execute(
            &mut session,
            "insert_block",
            &json!({"markdown":"Pending edit"}),
        );
        assert!(edit.get("error").is_none());
        let delivery = execute(&mut session, "save", &json!({}));
        assert!(delivery["bytes"].is_array());
        assert!(session.as_ref().unwrap().is_dirty());
        assert!(
            execute(&mut session, "undo", &json!([]))
                .get("error")
                .is_some()
        );
        assert!(
            execute(&mut session, "save", &json!({"path":"document.adf"}))
                .get("error")
                .is_some()
        );
        assert_eq!(
            execute(&mut session, "capabilities", &json!({}))["delivery"]["acknowledgement_required"],
            true
        );
        assert_eq!(open(&mut session, b"# Replacement".to_vec())["ok"], false);
        execute(
            &mut session,
            "cancel_save",
            &json!({"token":delivery["token"]}),
        );
        assert!(session.as_ref().unwrap().is_dirty());
        let bytes = legacy_save(&mut session, true);
        execute(
            &mut session,
            "insert_block",
            &json!({"markdown":"Later edit"}),
        );
        assert_eq!(legacy_save(&mut session, false), bytes);
        let token = session
            .as_ref()
            .unwrap()
            .pending_save_token()
            .unwrap()
            .to_string();
        let stale = execute(&mut session, "acknowledge_save", &json!({"token":token}));
        assert!(stale.get("error").is_some());
        assert!(session.as_ref().unwrap().is_dirty());
        let delivery = execute(&mut session, "save", &json!({}));
        let ack = execute(
            &mut session,
            "acknowledge_save",
            &json!({"token":delivery["token"]}),
        );
        assert!(ack.get("error").is_none());
        assert!(!session.as_ref().unwrap().is_dirty());
        assert_eq!(open(&mut session, b"# Replacement".to_vec())["ok"], true);
    }
}
