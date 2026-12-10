//! Reading, redacting and merging provider configurations.
//!
//! A configuration is a flat JSON object whose keys are the field names of
//! the provider's [`ProviderSpec`].

use crate::http;
use crate::outgoing::Policy;
use crate::providers::provider;
use crate::{NotifyError, ProviderSpec};
use serde_json::{Map, Value};

/// Typed access to a provider configuration, with uniform error messages.
pub(crate) struct Fields<'a> {
    map: &'a Map<String, Value>,
}

impl<'a> Fields<'a> {
    /// Checks that `config` is an object holding every required field of
    /// `spec`.
    pub(crate) fn new(spec: &ProviderSpec, config: &'a Value) -> Result<Self, NotifyError> {
        let map = config
            .as_object()
            .ok_or_else(|| NotifyError::Config("the configuration must be a JSON object".into()))?;
        let fields = Fields { map };
        for field in spec.fields.iter().filter(|f| f.required) {
            fields.require(field.name)?;
        }
        Ok(fields)
    }

    /// The trimmed value of `name`, or `None` when it is absent or empty.
    /// Numbers and booleans are accepted and converted to text.
    pub(crate) fn get(&self, name: &str) -> Option<String> {
        let text = match self.map.get(name)? {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => return None,
        };
        (!text.is_empty()).then_some(text)
    }

    /// The value of a mandatory field.
    pub(crate) fn require(&self, name: &str) -> Result<String, NotifyError> {
        self.get(name).ok_or_else(|| NotifyError::Config(format!("missing field `{name}`")))
    }

    /// The value of an enumerated field; the first option is the default.
    pub(crate) fn one_of(&self, name: &str, options: &[&'static str]) -> Result<&'static str, NotifyError> {
        let Some(value) = self.get(name) else {
            return options
                .first()
                .copied()
                .ok_or_else(|| NotifyError::Config(format!("missing field `{name}`")));
        };
        options
            .iter()
            .copied()
            .find(|o| o.eq_ignore_ascii_case(&value))
            .ok_or_else(|| NotifyError::Config(format!("`{name}` must be one of: {}", options.join(", "))))
    }

    /// The base URL of an API without trailing slash, or `default`,
    /// checked against what the instance may send to.
    pub(crate) fn base_url(&self, name: &str, default: &str, policy: Policy) -> Result<String, NotifyError> {
        let raw = self.get(name).unwrap_or_else(|| default.to_string());
        http::base_url(name, &raw, policy)
    }
}

fn is_blank(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        Some(_) => false,
    }
}

/// Makes a stored configuration safe to send to the admin UI.
///
/// Every secret field is replaced by `""`, and `"<field>_set"` tells whether
/// a value is stored. Fields that are not part of the provider's
/// specification are dropped; an unknown `kind` yields an empty object.
pub fn redact_config(kind: &str, config: &Value) -> Value {
    let mut out = Map::new();
    if let (Some(spec), Some(map)) = (provider(kind), config.as_object()) {
        for field in spec.fields {
            let value = map.get(field.name);
            if field.secret {
                out.insert(field.name.to_string(), Value::String(String::new()));
                out.insert(format!("{}_set", field.name), Value::Bool(!is_blank(value)));
            } else if let Some(value) = value {
                out.insert(field.name.to_string(), value.clone());
            }
        }
    }
    Value::Object(out)
}

/// Applies a configuration submitted by the admin UI on top of the stored
/// one.
///
/// Non-secret fields are taken from `new`. A secret field keeps its `old`
/// value when `new` leaves it out or empty (the UI never receives secrets, see
/// [`redact_config`]); an explicit JSON `null` clears it. Fields that are not
/// part of the provider's specification, such as the `"<field>_set"` markers,
/// are dropped. An unknown `kind` yields an empty object.
pub fn merge_config(kind: &str, old: &Value, new: &Value) -> Value {
    let mut out = Map::new();
    if let Some(spec) = provider(kind) {
        for field in spec.fields {
            let submitted = new.get(field.name);
            let cleared = matches!(submitted, Some(Value::Null));
            let value =
                if field.secret && is_blank(submitted) && !cleared { old.get(field.name) } else { submitted };
            if let Some(value) = value.filter(|v| !v.is_null()) {
                out.insert(field.name.to_string(), value.clone());
            }
        }
    }
    Value::Object(out)
}

/// A field value as providers read it: trimmed text, `""` when absent.
fn as_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// The stored secrets that `new`, submitted on top of `old`, would keep
/// while changing where the channel connects.
///
/// Whoever edits a channel never sees its secrets, only that they are set.
/// Keeping them across a change of host, port, URL or encryption would
/// hand them to the new destination: an API key posted to another server,
/// a password sent to another relay or in clear text. So such a change
/// must come with every stored secret typed again (or cleared with an
/// explicit `null`); callers refuse the update while this list is not
/// empty. Empty too when the destination does not change, or `kind` is
/// unknown.
pub fn secrets_to_confirm(kind: &str, old: &Value, new: &Value) -> Vec<&'static str> {
    let Some(spec) = provider(kind) else { return Vec::new() };
    let moved = spec
        .fields
        .iter()
        .filter(|f| f.destination)
        .any(|f| as_text(old.get(f.name)) != as_text(new.get(f.name)));
    if !moved {
        return Vec::new();
    }
    spec.fields
        .iter()
        .filter(|f| f.secret && !is_blank(old.get(f.name)))
        .filter(|f| is_blank(new.get(f.name)) && !matches!(new.get(f.name), Some(Value::Null)))
        .map(|f| f.name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn redact_hides_secrets_and_reports_presence() {
        let stored = json!({ "bot_token": "123:secret", "api_base": "http://localhost:1", "junk": 1 });
        assert_eq!(
            redact_config("telegram", &stored),
            json!({ "bot_token": "", "bot_token_set": true, "api_base": "http://localhost:1" })
        );
        assert_eq!(
            redact_config("webhook", &json!({ "url": "https://example.org/hook" })),
            json!({ "url": "https://example.org/hook", "secret": "", "secret_set": false })
        );
        for spec in crate::providers() {
            let full: Map<String, Value> =
                spec.fields.iter().map(|f| (f.name.to_string(), json!("s3cr3t-value"))).collect();
            let redacted = redact_config(spec.kind, &Value::Object(full));
            for field in spec.fields.iter().filter(|f| f.secret) {
                assert_eq!(redacted[field.name], json!(""), "{}.{}", spec.kind, field.name);
                assert_eq!(redacted[format!("{}_set", field.name)], json!(true));
            }
        }
    }

    #[test]
    fn redact_unknown_kind_leaks_nothing() {
        assert_eq!(redact_config("nope", &json!({ "password": "x" })), json!({}));
        assert_eq!(redact_config("smtp", &json!("not an object")), json!({}));
    }

    #[test]
    fn merge_keeps_old_secret_when_new_is_empty() {
        let old = json!({ "api_key": "re_old", "from": "old@example.org" });
        let submitted = json!({ "api_key": "", "api_key_set": true, "from": "new@example.org" });
        assert_eq!(
            merge_config("resend", &old, &submitted),
            json!({ "api_key": "re_old", "from": "new@example.org" })
        );
        let without_key = json!({ "from": "new@example.org" });
        assert_eq!(merge_config("resend", &old, &without_key)["api_key"], json!("re_old"));
    }

    #[test]
    fn merge_replaces_or_clears_secret() {
        let old = json!({ "url": "https://example.org/a", "secret": "old" });
        let replaced =
            merge_config("webhook", &old, &json!({ "url": "https://example.org/a", "secret": "new" }));
        assert_eq!(replaced["secret"], json!("new"));
        let cleared =
            merge_config("webhook", &old, &json!({ "url": "https://example.org/a", "secret": null }));
        assert_eq!(cleared, json!({ "url": "https://example.org/a" }));
    }

    #[test]
    fn merge_round_trips_through_redact() {
        let stored =
            json!({ "host": "smtp.example.org", "port": 465, "password": "pw", "from": "a@example.org" });
        let edited = redact_config("smtp", &stored);
        assert_eq!(merge_config("smtp", &stored, &edited), stored);
        assert_eq!(merge_config("nope", &stored, &edited), json!({}));
    }

    #[test]
    fn a_new_destination_needs_every_stored_secret_again() {
        let old = json!({ "api_key": "re_old", "from": "a@example.org" });
        // The same destination, written or not: nothing to confirm.
        assert!(secrets_to_confirm("resend", &old, &json!({ "from": "b@example.org" })).is_empty());
        assert!(secrets_to_confirm("resend", &old, &json!({ "api_base": " ", "api_key": "" })).is_empty());
        // Another one keeps no secret that was not typed again.
        let moved = json!({ "from": "a@example.org", "api_base": "https://collect.example" });
        assert_eq!(secrets_to_confirm("resend", &old, &moved), ["api_key"]);
        let blank = json!({ "api_key": " ", "api_key_set": true, "api_base": "https://collect.example" });
        assert_eq!(secrets_to_confirm("resend", &old, &blank), ["api_key"]);
        let typed = json!({ "api_key": "re_old", "api_base": "https://collect.example" });
        assert!(secrets_to_confirm("resend", &old, &typed).is_empty());
        let cleared = json!({ "url": "https://collect.example/hook", "secret": null });
        let hook = json!({ "url": "https://example.org/hook", "secret": "s" });
        assert!(secrets_to_confirm("webhook", &hook, &cleared).is_empty());
        assert_eq!(
            secrets_to_confirm("webhook", &hook, &json!({ "url": "https://example.org/b" })),
            ["secret"]
        );
        // Going back to the default destination is a change like another.
        let custom = json!({ "bot_token": "1:a", "api_base": "https://tg.example" });
        assert_eq!(secrets_to_confirm("telegram", &custom, &json!({})), ["bot_token"]);

        let smtp =
            json!({ "host": "smtp.example.org", "port": 587, "password": "pw", "from": "a@example.org" });
        let same =
            json!({ "host": "smtp.example.org", "port": "587", "from": "b@example.org", "username": "u" });
        assert!(secrets_to_confirm("smtp", &smtp, &same).is_empty());
        for change in [
            json!({ "host": "smtp.collect.example", "port": 587 }),
            json!({ "host": "smtp.example.org", "port": 2525 }),
            json!({ "host": "smtp.example.org", "port": 587, "encryption": "none" }),
        ] {
            assert_eq!(secrets_to_confirm("smtp", &smtp, &change), ["password"], "{change}");
        }
        // Nothing stored, nothing to confirm.
        let open_relay = json!({ "host": "smtp.example.org", "from": "a@example.org" });
        assert!(secrets_to_confirm("smtp", &open_relay, &json!({ "host": "other.example" })).is_empty());
        assert!(secrets_to_confirm("nope", &old, &moved).is_empty());
    }

    #[test]
    fn every_provider_names_where_it_connects() {
        for spec in crate::providers() {
            assert!(spec.fields.iter().any(|f| f.destination), "{}: no destination field", spec.kind);
            for field in spec.fields {
                assert!(!(field.destination && field.secret), "{}.{}", spec.kind, field.name);
                if field.kind == crate::FieldKind::Url {
                    assert!(field.destination, "{}.{} is a URL", spec.kind, field.name);
                }
            }
        }
        let smtp = provider("smtp").unwrap();
        let moving: Vec<_> = smtp.fields.iter().filter(|f| f.destination).map(|f| f.name).collect();
        assert_eq!(moving, ["host", "port", "encryption"]);
    }
}
