//! Data exchanged with the REST API (see `docs/api.md`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    #[default]
    None,
    Read,
    Editor,
    Owner,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::None => "none",
            Level::Read => "read",
            Level::Editor => "editor",
            Level::Owner => "owner",
        }
    }

    pub fn parse(s: &str) -> Level {
        match s {
            "read" => Level::Read,
            "editor" => Level::Editor,
            "owner" => Level::Owner,
            _ => Level::None,
        }
    }

    /// Translation key of the level name.
    pub fn label_key(self) -> &'static str {
        match self {
            Level::None => "ui-level-none",
            Level::Read => "ui-level-read",
            Level::Editor => "ui-level-editor",
            Level::Owner => "ui-level-owner",
        }
    }

    pub fn can_write(self) -> bool {
        self >= Level::Editor
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Language {
    pub code: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Status {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub setup_required: bool,
    #[serde(default)]
    pub instance_name: String,
    #[serde(default)]
    pub public_url: String,
    #[serde(default)]
    pub languages: Vec<Language>,
    /// Served by the desktop or mobile app from a local instance.
    #[serde(default)]
    pub desktop: bool,
    /// Desktop only: the local instance is linked to a server.
    #[serde(default)]
    pub connected: bool,
    /// Desktop only: Local mode, no server and no account.
    #[serde(default)]
    pub local: bool,
    /// Anyone can create an account here.
    #[serde(default)]
    pub registration: bool,
    /// Links shown on the sign-up page, with a box to tick; empty when unset.
    #[serde(default)]
    pub terms_url: String,
    #[serde(default)]
    pub privacy_url: String,
    /// Where the project lives; issues are reported there.
    #[serde(default)]
    pub repository_url: String,
    /// Origins allowed to show this instance in a frame; empty when none.
    #[serde(default)]
    pub frame_ancestors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct User {
    pub id: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub locale: String,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub created_at: i64,
    /// Administrators only: `false` until the address was confirmed.
    #[serde(default)]
    pub verified: Option<bool>,
    /// Administrators only: brains the account created, and their size.
    #[serde(default)]
    pub brains: Option<i64>,
    #[serde(default)]
    pub storage_bytes: Option<i64>,
}

impl User {
    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }
    pub fn is_guest(&self) -> bool {
        self.role == "guest"
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct UserEnvelope {
    pub user: User,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Me {
    pub user: User,
    #[serde(default)]
    pub can_create_brain: bool,
    #[serde(default)]
    pub delegated: bool,
    /// A new address that still waits for its confirmation link.
    #[serde(default)]
    pub pending_email: Option<String>,
    /// Anyone can sign up here, so the administrator role opens no brain:
    /// an administrator sees theirs and those shared with them.
    #[serde(default)]
    pub brains_private: bool,
    /// Present where encrypted brains are offered or in use.
    #[serde(default)]
    pub encryption: Option<Encryption>,
    /// The instance lets people make API keys.
    #[serde(default)]
    pub api_keys: bool,
}

/// Where the account stands with encrypted brains.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Encryption {
    /// `off`, `optional` or `default`.
    #[serde(default)]
    pub mode: String,
    /// This session was opened with the password and holds the account key.
    #[serde(default)]
    pub unlocked: bool,
    #[serde(default)]
    pub recovery_key_saved: bool,
    #[serde(default)]
    pub encrypted_brains: i64,
}

impl Encryption {
    pub fn offered(&self) -> bool {
        self.mode == "optional" || self.mode == "default"
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct RecoveryKey {
    #[serde(default)]
    pub recovery_key: String,
}

/// Answer to a profile change.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ProfileSaved {
    pub user: User,
    #[serde(default)]
    pub pending_email: Option<String>,
}

/// A brain the account created, with the size of its files.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct OwnedBrain {
    pub id: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub bytes: i64,
}

/// What an account uses against its quotas; a limit of 0 means none.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Usage {
    #[serde(default)]
    pub brains: i64,
    #[serde(default)]
    pub max_brains: i64,
    #[serde(default)]
    pub storage_bytes: i64,
    #[serde(default)]
    pub max_storage_bytes: i64,
    #[serde(default)]
    pub owned: Vec<OwnedBrain>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct UsageEnvelope {
    pub usage: Usage,
}

/// A folder shared with an address that has no account yet.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct PendingShare {
    pub id: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub level: Level,
    #[serde(default)]
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct PendingShares {
    #[serde(default)]
    pub shares: Vec<PendingShare>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Brain {
    pub id: String,
    pub slug: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub level: Level,
    #[serde(default)]
    pub file_count: usize,
    /// What the server stores for this brain is encrypted.
    #[serde(default)]
    pub encrypted: bool,
    /// Error code saying why this session cannot open it.
    #[serde(default)]
    pub locked: Option<String>,
    /// Its encryption was interrupted and can be asked for again.
    #[serde(default)]
    pub converting: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Brains {
    pub brains: Vec<Brain>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct BrainEnvelope {
    pub brain: Brain,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct TreeEntry {
    pub path: String,
    #[serde(default)]
    pub is_dir: bool,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub hash: Option<String>,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub updated_by: Option<String>,
    #[serde(default)]
    pub level: Level,
    #[serde(default)]
    pub restricted: bool,
    /// A note that is archived or replaced by another.
    #[serde(default)]
    pub archived: bool,
    /// A pinned note: one that must never be forgotten.
    #[serde(default)]
    pub pinned: bool,
}

/// A note proposed for sorting (`GET /brains/{brain}/to-sort`).
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ToSortNote {
    pub path: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub read_at: Option<i64>,
    #[serde(default)]
    pub reads: i64,
    #[serde(default)]
    pub level: Level,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ToSort {
    #[serde(default)]
    pub notes: Vec<ToSortNote>,
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub older_than_days: i64,
    /// False for an encrypted brain: only modifications count there.
    #[serde(default)]
    pub reads_recorded: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Tree {
    pub entries: Vec<TreeEntry>,
    #[serde(default)]
    pub seq: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct FileMeta {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct WriteResult {
    pub outcome: String,
    #[serde(default)]
    pub meta: FileMeta,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub conflict_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Deleted {
    #[serde(default)]
    pub deleted: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Change {
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub op: String,
    #[serde(default)]
    pub hash: Option<String>,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub author_id: Option<String>,
    #[serde(default)]
    pub author_name: String,
    #[serde(default)]
    pub via: String,
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub at: i64,
    /// On a put: the file arrived here by a move from this path.
    #[serde(default)]
    pub moved_from: Option<String>,
    /// On a delete: the file left for this path.
    #[serde(default)]
    pub moved_to: Option<String>,
}

/// What a history entry did to the path, for the timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind {
    Edited,
    Created,
    Deleted,
    MovedFrom(String),
    MovedTo(String),
}

impl Change {
    /// `oldest` says whether this is the first entry known for the path.
    pub fn kind(&self, oldest: bool) -> ChangeKind {
        let named = |p: &Option<String>| p.as_deref().filter(|p| !p.is_empty()).map(str::to_string);
        if self.op == "delete" {
            match named(&self.moved_to) {
                Some(to) => ChangeKind::MovedTo(to),
                None => ChangeKind::Deleted,
            }
        } else if let Some(from) = named(&self.moved_from) {
            ChangeKind::MovedFrom(from)
        } else if oldest {
            ChangeKind::Created
        } else {
            ChangeKind::Edited
        }
    }

    /// The AI client that made the change, if any.
    pub fn ai(&self) -> Option<&str> {
        self.client.as_deref().filter(|c| !c.is_empty())
    }
    /// Who to show: the AI client when there is one, else the author.
    pub fn actor(&self) -> &str {
        self.ai().unwrap_or(&self.author_name)
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Changes {
    #[serde(default)]
    pub changes: Vec<Change>,
    #[serde(default)]
    pub now: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Links {
    #[serde(default)]
    pub outgoing: Vec<String>,
    #[serde(default)]
    pub incoming: Vec<String>,
    #[serde(default)]
    pub unresolved: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct SearchHit {
    pub path: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub snippet: String,
    /// `keyword`, `semantic` or `both`; absent on servers without semantic search.
    #[serde(default, rename = "match")]
    pub match_kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct SearchHits {
    #[serde(default)]
    pub hits: Vec<SearchHit>,
    /// The mode the server used; absent on servers without semantic search.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub semantic_available: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct SemanticModel {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub dimensions: u32,
    #[serde(default)]
    pub size_bytes: i64,
    #[serde(default)]
    pub license: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct SemanticInstall {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub progress: Option<f64>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct SemanticIndex {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub notes_indexed: u64,
    #[serde(default)]
    pub notes_total: u64,
    #[serde(default)]
    pub chunks: u64,
}

/// `GET /admin/semantic`.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct SemanticStatus {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub model: Option<SemanticModel>,
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub install: SemanticInstall,
    #[serde(default)]
    pub index: SemanticIndex,
}

impl SemanticStatus {
    /// Something is in progress: keep polling.
    pub fn busy(&self) -> bool {
        matches!(self.install.state.as_str(), "downloading" | "verifying") || self.index.state == "indexing"
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct GraphNode {
    pub path: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub degree: usize,
    #[serde(default)]
    pub archived: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct GraphEdge {
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct GraphData {
    #[serde(default)]
    pub nodes: Vec<GraphNode>,
    #[serde(default)]
    pub edges: Vec<GraphEdge>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Grant {
    #[serde(default)]
    pub path: String,
    pub user_id: String,
    #[serde(default)]
    pub user_name: String,
    #[serde(default)]
    pub user_email: String,
    #[serde(default)]
    pub level: Level,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Grants {
    #[serde(default)]
    pub grants: Vec<Grant>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Users {
    #[serde(default)]
    pub users: Vec<User>,
    /// `false` where members are strangers to each other: there is nobody
    /// to pick from, a folder is shared by typing an address.
    #[serde(default = "yes")]
    pub directory: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Restriction {
    pub brain_id: String,
    #[serde(default)]
    pub path: String,
    pub level: Level,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Authorization {
    pub id: String,
    #[serde(default)]
    pub client_name: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub last_used: Option<i64>,
    #[serde(default)]
    pub create_brains: bool,
    #[serde(default)]
    pub restrictions: Vec<Restriction>,
}

/// An API key, as listed (never with its secret).
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ApiKey {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub grants: Vec<Restriction>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub last_used_at: Option<i64>,
    /// Only in the answer to its creation.
    #[serde(default)]
    pub key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ApiKeys {
    #[serde(default)]
    pub api_keys: Vec<ApiKey>,
    /// Every scope a key can hold.
    #[serde(default)]
    pub scopes: Vec<String>,
}

/// What a page of an embedded instance tells the page that frames it.
/// It names the note, never its content.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EmbedMessage<'a> {
    /// Always `memex`, to tell these messages from any other.
    pub source: &'static str,
    /// `note:open` or `note:saved`.
    #[serde(rename = "type")]
    pub kind: &'a str,
    /// Address of the brain, as in the URL of the page.
    pub brain: &'a str,
    /// Path of the note in the brain.
    pub path: &'a str,
    /// `note:saved`: hash of the version now stored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<&'a str>,
}

/// Whether a URL query asks for the embedded mode (`embed=1`), asks to
/// leave it (`embed=0`), or says nothing.
pub fn embed_param(query: &str) -> Option<bool> {
    query
        .trim_start_matches('?')
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .filter(|(key, _)| *key == "embed")
        .map(|(_, value)| value == "1")
        .next_back()
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Authorizations {
    #[serde(default)]
    pub authorizations: Vec<Authorization>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Invitation {
    pub id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub grants: Vec<Restriction>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub max_uses: i64,
    #[serde(default)]
    pub uses: i64,
    #[serde(default)]
    pub revoked: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Invitations {
    #[serde(default)]
    pub invitations: Vec<Invitation>,
    #[serde(default)]
    pub now: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct InvitationCreated {
    pub url: String,
    #[serde(default)]
    pub sent: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct InviteInfo {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub inviter: Option<String>,
    #[serde(default)]
    pub instance_name: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ResetInfo {
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub name: String,
    /// Encrypted brains the account loses without its recovery key.
    #[serde(default)]
    pub encrypted_brains: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct UrlEnvelope {
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct NotifyEvent {
    pub event: String,
    #[serde(default)]
    pub label_key: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct NotifyChannelRef {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub address_kind: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct NotifyPref {
    pub event: String,
    pub channel_id: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct MyNotifications {
    #[serde(default)]
    pub events: Vec<NotifyEvent>,
    #[serde(default)]
    pub channels: Vec<NotifyChannelRef>,
    #[serde(default)]
    pub contacts: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub prefs: Vec<NotifyPref>,
    #[serde(default)]
    pub customized: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct AdminSettings {
    #[serde(default)]
    pub instance_name: String,
    #[serde(default)]
    pub allow_member_brains: bool,
    /// `off`, `optional` or `default`.
    #[serde(default)]
    pub brain_encryption: String,
    #[serde(default)]
    pub update_mode: String,
    #[serde(default)]
    pub public_url: String,
    #[serde(default)]
    pub public_url_is_configured: bool,
    /// `closed` or `open`.
    #[serde(default)]
    pub registration: String,
    /// Whether the instance can send e-mail, which open sign-ups need.
    #[serde(default)]
    pub email_channel: bool,
    #[serde(default)]
    pub max_accounts: i64,
    #[serde(default)]
    pub max_brains_per_member: i64,
    #[serde(default)]
    pub max_storage_mb_per_member: i64,
    #[serde(default)]
    pub terms_url: String,
    #[serde(default)]
    pub privacy_url: String,
    /// Failed sign-ins accepted per client address within the window.
    #[serde(default)]
    pub login_attempts: i64,
    /// Failed sign-ins accepted per account within the window.
    #[serde(default)]
    pub login_account_attempts: i64,
    #[serde(default)]
    pub login_window_minutes: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct AuditEntry {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub at: i64,
    #[serde(default)]
    pub actor: String,
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub detail: String,
}

/// A brain of the instance as an administrator is told of it.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct InstanceBrain {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub owners: Vec<BrainOwner>,
    /// The administrator role does not open it.
    #[serde(default)]
    pub private: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct BrainOwner {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct InstanceBrains {
    #[serde(default)]
    pub brains: Vec<InstanceBrain>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Audit {
    #[serde(default)]
    pub entries: Vec<AuditEntry>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct FieldSpec {
    pub name: String,
    #[serde(default)]
    pub label_key: String,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub placeholder: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub options: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ProviderSpec {
    pub kind: String,
    #[serde(default)]
    pub label_key: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub fields: Vec<FieldSpec>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Providers {
    #[serde(default)]
    pub providers: Vec<ProviderSpec>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Channel {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub config: serde_json::Value,
    #[serde(default)]
    pub address_kind: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Channels {
    #[serde(default)]
    pub channels: Vec<Channel>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct OkResult {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct UpdateStatus {
    #[serde(default)]
    pub current: String,
    #[serde(default)]
    pub latest: Option<String>,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub last_checked: Option<i64>,
    #[serde(default)]
    pub notes_url: Option<String>,
    #[serde(default)]
    pub can_self_update: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct Health {
    #[serde(default)]
    pub version: String,
}

// ----- OAuth consent ---------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ConsentClient {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub redirect_host: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ConsentFolder {
    pub path: String,
    #[serde(default)]
    pub level: Level,
    #[serde(default)]
    pub partial: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ConsentBrain {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub root_level: Level,
    #[serde(default)]
    pub folders: Vec<ConsentFolder>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ConsentUser {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ConsentError {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub message: String,
}

/// Answer of `GET /oauth/consent`: exactly one of the three shapes.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct ConsentInfo {
    #[serde(default)]
    pub client: Option<ConsentClient>,
    #[serde(default)]
    pub can_write: bool,
    /// The user may let the client create brains of its own.
    #[serde(default)]
    pub can_create_brains: bool,
    #[serde(default)]
    pub user: Option<ConsentUser>,
    #[serde(default)]
    pub brains: Vec<ConsentBrain>,
    #[serde(default)]
    pub error: Option<ConsentError>,
    /// With `error`: where to send the user back, when the client can be trusted.
    #[serde(default)]
    pub return_url: Option<String>,
    /// Only in the answer to the decision (POST).
    #[serde(default)]
    pub redirect: Option<String>,
    /// Desktop app, Local mode: the request as the app holds it.
    #[serde(default)]
    pub request: Option<super::desktop::AiRequest>,
    /// Desktop app, Local mode: the answer to the decision, `approved` or
    /// `refused`. The way back to the client is the browser's, not ours.
    #[serde(default)]
    pub decision: Option<String>,
}

// ----- real-time events ------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    Changed {
        brain_id: String,
        change: Change,
    },
    ScopeChanged {
        #[serde(default)]
        brain_id: Option<String>,
    },
    BrainsChanged,
    PublicUrl {
        url: String,
    },
    Resync,
    /// Desktop app only: the state of the sync with the server changed.
    SyncState {
        sync: super::desktop::SyncState,
    },
    /// Desktop app, Local mode: AI access changed, or a request of an AI
    /// client waits for an answer.
    Ai {
        ai: super::desktop::AiState,
    },
    /// Desktop app: the spaces, or a brain being copied between two of
    /// them, changed.
    Spaces {
        #[serde(default)]
        space: Option<String>,
        #[serde(default)]
        spaces: Vec<super::desktop::SpaceState>,
        #[serde(default)]
        moves: Vec<super::desktop::MoveState>,
    },
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embed_mode_is_asked_for_in_the_query() {
        assert_eq!(embed_param("?embed=1"), Some(true));
        assert_eq!(embed_param("q=x&embed=1"), Some(true));
        assert_eq!(embed_param("?embed=0"), Some(false));
        assert_eq!(embed_param("?embed=true"), Some(false));
        assert_eq!(embed_param("?embedded=1&x=embed=1"), None);
        assert_eq!(embed_param(""), None);
    }

    /// What the framing page is told: where, never what.
    #[test]
    fn an_embed_message_names_the_note_and_nothing_else() {
        let open =
            EmbedMessage { source: "memex", kind: "note:open", brain: "notes", path: "A/b.md", hash: None };
        assert_eq!(
            serde_json::to_string(&open).unwrap(),
            r#"{"source":"memex","type":"note:open","brain":"notes","path":"A/b.md"}"#
        );
        let saved = EmbedMessage { kind: "note:saved", hash: Some("h1"), ..open };
        assert_eq!(
            serde_json::to_string(&saved).unwrap(),
            r#"{"source":"memex","type":"note:saved","brain":"notes","path":"A/b.md","hash":"h1"}"#
        );
    }

    #[test]
    fn levels_are_ordered() {
        assert!(Level::None < Level::Read && Level::Read < Level::Editor && Level::Editor < Level::Owner);
        assert_eq!(Level::parse("editor"), Level::Editor);
        assert_eq!(Level::parse("???"), Level::None);
        assert_eq!(serde_json::to_string(&Level::Editor).unwrap(), "\"editor\"");
    }

    #[test]
    fn parses_events() {
        let e: ServerEvent = serde_json::from_str(
            r#"{"type":"changed","brain_id":"b1","change":{"seq":4,"path":"a.md","op":"put","hash":"h","prev_hash":null,"size":3,"author_id":"u","author_name":"Thomas","via":"mcp","client":"Claude","commit_oid":null,"at":10}}"#,
        )
        .unwrap();
        match e {
            ServerEvent::Changed { brain_id, change } => {
                assert_eq!(brain_id, "b1");
                assert_eq!(change.actor(), "Claude");
                assert_eq!(change.ai(), Some("Claude"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(serde_json::from_str::<ServerEvent>(r#"{"type":"resync"}"#).unwrap(), ServerEvent::Resync);
        assert_eq!(
            serde_json::from_str::<ServerEvent>(r#"{"type":"brains_changed"}"#).unwrap(),
            ServerEvent::BrainsChanged
        );
        assert_eq!(
            serde_json::from_str::<ServerEvent>(r#"{"type":"public_url","url":"https://x"}"#).unwrap(),
            ServerEvent::PublicUrl { url: "https://x".into() }
        );
        assert_eq!(
            serde_json::from_str::<ServerEvent>(r#"{"type":"new_thing","x":1}"#).unwrap(),
            ServerEvent::Unknown
        );
        match serde_json::from_str::<ServerEvent>(
            r#"{"type":"ai","ai":{"enabled":true,"requests":[{"id":"r1"}]}}"#,
        )
        .unwrap()
        {
            ServerEvent::Ai { ai } => assert!(ai.enabled && ai.requests.len() == 1),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn optional_capabilities_default_to_absent() {
        // A plain web server: no desktop fields, keyword-only search.
        let s: Status = serde_json::from_str(r#"{"version":"0.1.0","setup_required":false}"#).unwrap();
        assert!(!s.desktop && !s.connected);
        let h: SearchHits =
            serde_json::from_str(r#"{"hits":[{"path":"a.md","title":"A","snippet":"x","score":1.0}]}"#)
                .unwrap();
        assert_eq!((h.mode, h.semantic_available, h.hits[0].match_kind.clone()), (None, None, None));
        let h: SearchHits = serde_json::from_str(
            r#"{"hits":[{"path":"a.md","title":"A","snippet":"x","score":0.4,"match":"semantic"}],"mode":"hybrid","semantic_available":true}"#,
        )
        .unwrap();
        assert_eq!(h.hits[0].match_kind.as_deref(), Some("semantic"));
        assert_eq!(h.semantic_available, Some(true));
        let s: Status = serde_json::from_str(r#"{"desktop":true,"connected":false}"#).unwrap();
        assert!(s.desktop && !s.connected);
        let e: ServerEvent = serde_json::from_str(
            r#"{"type":"sync_state","sync":{"status":"offline","last_sync":null,"error":null,"brains":[]}}"#,
        )
        .unwrap();
        assert!(matches!(e, ServerEvent::SyncState { sync } if sync.is_offline()));
    }

    #[test]
    fn semantic_status() {
        let s: SemanticStatus = serde_json::from_str(
            r#"{"enabled":true,"model":{"id":"m","name":"Model","dimensions":384,"size_bytes":120000000,"license":"MIT"},"installed":false,
               "install":{"state":"downloading","progress":0.42,"error":null},"index":{"state":"idle","notes_indexed":0,"notes_total":10,"chunks":0}}"#,
        )
        .unwrap();
        assert!(s.busy());
        assert_eq!(s.install.progress, Some(0.42));
        let s: SemanticStatus =
            serde_json::from_str(r#"{"enabled":false,"model":null,"installed":false}"#).unwrap();
        assert!(!s.busy() && s.model.is_none());
        let s: SemanticStatus = serde_json::from_str(r#"{"enabled":true,"installed":true,"index":{"state":"indexing","notes_indexed":3,"notes_total":9,"chunks":20}}"#).unwrap();
        assert!(s.busy());
    }

    #[test]
    fn history_entries_tell_moves_from_creations_and_deletions() {
        let c = |json: &str| serde_json::from_str::<Change>(json).unwrap();
        assert_eq!(c(r#"{"op":"put"}"#).kind(true), ChangeKind::Created);
        assert_eq!(c(r#"{"op":"put"}"#).kind(false), ChangeKind::Edited);
        assert_eq!(c(r#"{"op":"delete"}"#).kind(false), ChangeKind::Deleted);
        assert_eq!(
            c(r#"{"op":"delete","moved_to":"Archive/a.md"}"#).kind(false),
            ChangeKind::MovedTo("Archive/a.md".into())
        );
        assert_eq!(
            c(r#"{"op":"put","moved_from":"Inbox/a.md"}"#).kind(true),
            ChangeKind::MovedFrom("Inbox/a.md".into())
        );
        // Empty or null fields mean "not a move".
        assert_eq!(c(r#"{"op":"delete","moved_to":""}"#).kind(false), ChangeKind::Deleted);
        assert_eq!(c(r#"{"op":"put","moved_from":null,"moved_to":null}"#).kind(true), ChangeKind::Created);
        // A put never reads `moved_to`, a delete never reads `moved_from`.
        assert_eq!(c(r#"{"op":"put","moved_to":"x"}"#).kind(false), ChangeKind::Edited);
        assert_eq!(c(r#"{"op":"delete","moved_from":"x"}"#).kind(false), ChangeKind::Deleted);
    }

    #[test]
    fn consent_shapes() {
        let c: ConsentInfo =
            serde_json::from_str(r#"{"error":{"code":"invalid_request","message":"bad"}}"#).unwrap();
        assert_eq!(c.error.unwrap().message, "bad");
        let c: ConsentInfo = serde_json::from_str(r#"{"redirect":"http://x/cb?code=1"}"#).unwrap();
        assert_eq!(c.redirect.as_deref(), Some("http://x/cb?code=1"));
        let c: ConsentInfo =
            serde_json::from_str(r#"{"error":{"code":"invalid_scope","message":"bad"},"return_url":"http://x/cb?error=invalid_scope"}"#).unwrap();
        assert!(c.error.is_some() && c.redirect.is_none());
        assert_eq!(c.return_url.as_deref(), Some("http://x/cb?error=invalid_scope"));
        let c: ConsentInfo = serde_json::from_str(
            r#"{"client":{"id":"c","name":"Claude","kind":"dcr","redirect_host":"claude.ai"},"scope":"read write","can_write":true,
               "user":{"name":"M","email":"m@x"},"brains":[{"id":"b","name":"B","slug":"b","root_level":"owner","folders":[{"path":"Clients","level":"editor","partial":false}]}]}"#,
        )
        .unwrap();
        assert_eq!(c.brains[0].folders[0].level, Level::Editor);
        assert!(c.can_write);
    }
}
