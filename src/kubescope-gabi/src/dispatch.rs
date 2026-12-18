//! Which function of the write mode runs each change the assistant may ask for.
//! Ported from `kubescope.gabi.dispatch`.
//!
//! The person confirmed it on a card of the chat first; the functions are the ones
//! the buttons of the write mode use, so the same limits hold.

use kubescope_sdk::context::Writes;
use kubescope_sdk::errors::AccessError;
use serde_json::Value;
use thiserror::Error;

use crate::actions::Request;

/// Why a change was not made.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DispatchError {
    /// The action reads or navigates: it changes nothing.
    #[error("{0} does not change the cluster")]
    NotAWrite(String),
    /// The write mode, the permission or the cluster refused.
    #[error(transparent)]
    Refused(#[from] AccessError),
}

fn text<'a>(request: &'a Request, name: &str) -> &'a str {
    request.args.get(name).and_then(Value::as_str).unwrap_or("")
}

/// Make the change a `write` request asks for, in `context`.
pub fn run_write(
    writes: &dyn Writes,
    request: &Request,
    context: &str,
) -> Result<(), DispatchError> {
    let namespace = text(request, "namespace");
    let name = text(request, "name");
    let kind = text(request, "kind");
    match request.action {
        "scale" => {
            let replicas = request
                .args
                .get("replicas")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            writes.scale_deployment(context, namespace, name, replicas)
        }
        "restart" => writes.restart_deployment(context, namespace, name),
        "evict_pod" => writes.evict_pod(context, namespace, name),
        "delete" if kind == "Pod" => writes.delete_pod(context, namespace, name),
        "delete" => writes.delete_resource(context, kind, namespace, name),
        "replace" => {
            let document = request.args.get("document").unwrap_or(&Value::Null);
            writes.replace_resource(context, kind, namespace, name, document)
        }
        other => return Err(DispatchError::NotAWrite(other.to_string())),
    }
    .map_err(DispatchError::from)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use kubescope_sdk::context::CustomKind;
    use kubescope_sdk::errors::{Access, WriteModeOff};
    use serde_json::json;

    use super::*;
    use crate::actions::{Parsed, parse};

    /// Writes that only say which call they got.
    #[derive(Default)]
    struct Recording {
        calls: Mutex<Vec<String>>,
        refuse: bool,
    }

    impl Recording {
        fn note(&self, call: String) -> Access<()> {
            if self.refuse {
                return Err(WriteModeOff.into());
            }
            self.calls.lock().unwrap().push(call);
            Ok(())
        }
    }

    impl Writes for Recording {
        fn scale_deployment(&self, c: &str, ns: &str, n: &str, r: i64) -> Access<()> {
            self.note(format!("scale_deployment {c} {ns} {n} {r}"))
        }
        fn restart_deployment(&self, c: &str, ns: &str, n: &str) -> Access<()> {
            self.note(format!("restart_deployment {c} {ns} {n}"))
        }
        fn evict_pod(&self, c: &str, ns: &str, n: &str) -> Access<()> {
            self.note(format!("evict_pod {c} {ns} {n}"))
        }
        fn delete_pod(&self, c: &str, ns: &str, n: &str) -> Access<()> {
            self.note(format!("delete_pod {c} {ns} {n}"))
        }
        fn delete_resource(&self, c: &str, k: &str, ns: &str, n: &str) -> Access<()> {
            self.note(format!("delete_resource {c} {k} {ns} {n}"))
        }
        fn replace_resource(&self, c: &str, k: &str, ns: &str, n: &str, d: &Value) -> Access<()> {
            self.note(format!("replace_resource {c} {k} {ns} {n} {d}"))
        }
        fn patch_custom_resource(
            &self,
            _: &str,
            _: &CustomKind,
            _: &str,
            _: &str,
            _: &Value,
        ) -> Access<()> {
            unreachable!("the assistant never patches a custom resource")
        }
        fn run_update(&self, _: &str, _: &[String]) -> Access<String> {
            unreachable!("the assistant never updates an add-on")
        }
        fn run_remove(&self, _: &str, _: &[String]) -> Access<String> {
            unreachable!("the assistant never removes an add-on")
        }
    }

    fn request(document: Value) -> Request {
        let text = format!("```kubescope-action\n{document}\n```\n");
        match parse(&text).remove(0) {
            Parsed::Request(request) => request,
            Parsed::Invalid(invalid) => panic!("{}", invalid.reason),
        }
    }

    #[test]
    fn each_change_runs_the_change_of_the_context_with_its_arguments() {
        let cases = [
            (
                json!({"action": "scale", "namespace": "ns", "name": "web", "replicas": 2}),
                "scale_deployment ctx ns web 2",
            ),
            (
                json!({"action": "restart", "namespace": "ns", "name": "web"}),
                "restart_deployment ctx ns web",
            ),
            (
                json!({"action": "evict_pod", "namespace": "ns", "name": "p"}),
                "evict_pod ctx ns p",
            ),
            (
                json!({"action": "delete", "kind": "Pod", "namespace": "ns", "name": "p"}),
                "delete_pod ctx ns p",
            ),
            (
                json!({"action": "delete", "kind": "Service", "namespace": "ns", "name": "s"}),
                "delete_resource ctx Service ns s",
            ),
            (
                json!({"action": "replace", "kind": "Pod", "namespace": "ns", "name": "p", "document": {"a": 1}}),
                "replace_resource ctx Pod ns p {\"a\":1}",
            ),
        ];
        for (document, expected) in cases {
            let writes = Recording::default();
            run_write(&writes, &request(document), "ctx").unwrap();
            assert_eq!(*writes.calls.lock().unwrap(), [expected]);
        }
    }

    #[test]
    fn a_change_is_refused_when_the_write_mode_is_off() {
        let writes = Recording {
            refuse: true,
            ..Recording::default()
        };
        let asked = request(json!({"action": "restart", "namespace": "ns", "name": "web"}));
        let error = run_write(&writes, &asked, "ctx").unwrap_err();
        assert!(matches!(
            error,
            DispatchError::Refused(AccessError::WriteModeOff(_))
        ));
    }

    #[test]
    fn what_only_reads_or_navigates_is_not_a_change() {
        let writes = Recording::default();
        let asked = request(json!({"action": "refresh"}));
        let error = run_write(&writes, &asked, "ctx").unwrap_err();
        assert_eq!(error.to_string(), "refresh does not change the cluster");
        assert!(writes.calls.lock().unwrap().is_empty());
    }
}
