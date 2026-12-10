//! Static description of providers, so the admin UI can render their
//! configuration forms without knowing them.

use serde::{Deserialize, Serialize};

/// What a provider needs to address a recipient.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AddressKind {
    /// An e-mail address.
    Email,
    /// A phone number in international format.
    Phone,
    /// A Telegram chat id.
    Telegram,
    /// The channel has a fixed destination (webhook); no address is needed.
    None,
}

impl AddressKind {
    /// Stable identifier: `"email"`, `"phone"`, `"telegram"` or `"none"`.
    pub fn as_str(&self) -> &'static str {
        match self {
            AddressKind::Email => "email",
            AddressKind::Phone => "phone",
            AddressKind::Telegram => "telegram",
            AddressKind::None => "none",
        }
    }

    /// Translation key of the label shown next to the address input.
    pub fn label_key(&self) -> &'static str {
        match self {
            AddressKind::Email => "notify-address-email",
            AddressKind::Phone => "notify-address-phone",
            AddressKind::Telegram => "notify-address-telegram",
            AddressKind::None => "notify-address-none",
        }
    }
}

/// How a configuration field is edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    /// Free text.
    Text,
    /// Free text that must be masked while typing.
    Password,
    /// An integer.
    Number,
    /// A checkbox.
    Bool,
    /// An `http(s)` URL.
    Url,
}

/// Describes one configuration field so the admin UI can render a form
/// generically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FieldSpec {
    /// Key of the field in the JSON configuration.
    pub name: &'static str,
    /// Translation key of the field label.
    pub label_key: &'static str,
    /// Secret fields are never sent back to the UI (see `redact_config`).
    pub secret: bool,
    /// Whether the provider cannot work without this field.
    pub required: bool,
    /// Example or default value shown in the empty input.
    pub placeholder: &'static str,
    /// Input type.
    pub kind: FieldKind,
    /// Allowed values; empty when the field is free-form. The first one is
    /// the default.
    pub options: &'static [&'static str],
    /// Whether the field decides where the channel connects, and so where
    /// its secrets are sent (see `secrets_to_confirm`).
    #[serde(skip)]
    pub destination: bool,
}

impl FieldSpec {
    /// A required, non-secret, free-text field.
    pub const fn text(name: &'static str, label_key: &'static str, placeholder: &'static str) -> Self {
        FieldSpec {
            name,
            label_key,
            secret: false,
            required: true,
            placeholder,
            kind: FieldKind::Text,
            options: &[],
            destination: false,
        }
    }

    /// A required secret field.
    pub const fn secret(name: &'static str, label_key: &'static str) -> Self {
        FieldSpec {
            name,
            label_key,
            secret: true,
            required: true,
            placeholder: "",
            kind: FieldKind::Password,
            options: &[],
            destination: false,
        }
    }

    /// An optional URL override, with its default as placeholder. A URL is
    /// where the channel connects.
    pub const fn url(name: &'static str, label_key: &'static str, placeholder: &'static str) -> Self {
        FieldSpec {
            name,
            label_key,
            secret: false,
            required: false,
            placeholder,
            kind: FieldKind::Url,
            options: &[],
            destination: true,
        }
    }

    /// Marks the field as optional.
    pub const fn optional(mut self) -> Self {
        self.required = false;
        self
    }

    /// Marks the field as mandatory.
    pub const fn required(mut self) -> Self {
        self.required = true;
        self
    }

    /// Marks the field as one that decides where the channel connects.
    pub const fn destination(mut self) -> Self {
        self.destination = true;
        self
    }

    /// Changes the input type.
    pub const fn with_kind(mut self, kind: FieldKind) -> Self {
        self.kind = kind;
        self
    }

    /// Restricts the field to a list of values; the first one is the default.
    pub const fn one_of(mut self, options: &'static [&'static str]) -> Self {
        self.options = options;
        self
    }
}

/// Describes one provider: its identifier, how recipients are addressed and
/// which configuration fields it takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ProviderSpec {
    /// Stable identifier stored with the configuration, e.g. `"smtp"`.
    pub kind: &'static str,
    /// Translation key of the provider name.
    pub label_key: &'static str,
    /// What the provider needs to address a recipient.
    pub address: AddressKind,
    /// Configuration fields, in display order.
    pub fields: &'static [FieldSpec],
}
