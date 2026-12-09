use crate::path::is_prefix;
use crate::NotePath;
use memex_crypt::KeyHandle;
use serde::{Deserialize, Serialize};

/// Instance-wide role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    Member,
    Guest,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Member => "member",
            Role::Guest => "guest",
        }
    }
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "admin" => Some(Role::Admin),
            "member" => Some(Role::Member),
            "guest" => Some(Role::Guest),
            _ => None,
        }
    }
}

/// Permission level on a folder. Ordered from weakest to strongest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    None,
    Read,
    Editor,
    Owner,
}

impl Level {
    pub fn as_str(&self) -> &'static str {
        match self {
            Level::None => "none",
            Level::Read => "read",
            Level::Editor => "editor",
            Level::Owner => "owner",
        }
    }
    pub fn parse(s: &str) -> Option<Level> {
        match s {
            "none" => Some(Level::None),
            "read" => Some(Level::Read),
            "editor" => Some(Level::Editor),
            "owner" => Some(Level::Owner),
            _ => None,
        }
    }
    pub fn allows(&self, action: Action) -> bool {
        *self >= action.required()
    }
}

/// What a caller wants to do on a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Read,
    Write,
    /// Change grants, delete the brain.
    Manage,
}

impl Action {
    pub fn required(&self) -> Level {
        match self {
            Action::Read => Level::Read,
            Action::Write => Level::Editor,
            Action::Manage => Level::Owner,
        }
    }
}

/// The interface through which a change was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    Web,
    Mcp,
    Sync,
    Cli,
    /// The REST API, called with an API key.
    Api,
    /// Edits made directly on the server's disk, recorded by reconciliation.
    External,
}

impl Via {
    pub fn as_str(&self) -> &'static str {
        match self {
            Via::Web => "web",
            Via::Mcp => "mcp",
            Via::Sync => "sync",
            Via::Cli => "cli",
            Via::Api => "api",
            Via::External => "external",
        }
    }
    pub fn parse(s: &str) -> Via {
        match s {
            "mcp" => Via::Mcp,
            "sync" => Via::Sync,
            "cli" => Via::Cli,
            "api" => Via::Api,
            "external" => Via::External,
            _ => Via::Web,
        }
    }
}

/// A cap applied on top of the user's own rights, chosen on the OAuth consent
/// screen. A token can never see more than these entries allow, and never more
/// than the user itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restriction {
    pub brain_id: String,
    pub path: String,
    pub level: Level,
}

/// The authenticated caller of an operation.
#[derive(Debug, Clone)]
pub struct Principal {
    pub user_id: String,
    pub user_name: String,
    pub role: Role,
    pub via: Via,
    /// Name of the OAuth client acting for the user (for example "Claude").
    pub client: Option<String>,
    /// `None` for first-party sessions; `Some` for delegated (OAuth) access.
    pub restrictions: Option<Vec<Restriction>>,
    /// Id of the OAuth consent a delegated access comes from.
    pub authorization: Option<String>,
    /// OAuth scope allows writes. Always true for first-party sessions.
    pub can_write: bool,
    /// What the session or token carries to open encrypted brains. `None`
    /// opens none of them.
    pub keys: Option<KeyHandle>,
}

impl Principal {
    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }
    /// True for first-party sessions (not an OAuth-delegated client).
    pub fn is_first_party(&self) -> bool {
        self.restrictions.is_none()
    }
}

/// Resolves the level granted on `path` from a list of `(folder, level)`
/// entries: the entry with the longest matching prefix wins. No match → `None`.
pub fn resolve<'a, I>(entries: I, path: &str) -> Level
where
    I: IntoIterator<Item = (&'a str, Level)>,
{
    let mut best: Option<(usize, Level)> = None;
    for (folder, level) in entries {
        if is_prefix(folder, path) {
            // `+1` so the root grant (length 0) still beats "no match".
            let weight = folder.len() + 1;
            if best.map(|(w, _)| weight > w).unwrap_or(true) {
                best = Some((weight, level));
            }
        }
    }
    best.map(|(_, l)| l).unwrap_or(Level::None)
}

/// True when some entry located strictly below `path` grants at least read
/// access. Used to keep parent folders visible (but empty) in listings.
pub fn has_visible_descendant<'a, I>(entries: I, path: &str) -> bool
where
    I: IntoIterator<Item = (&'a str, Level)>,
{
    entries
        .into_iter()
        .any(|(folder, level)| level >= Level::Read && folder != path && is_prefix(path, folder))
}

/// The set of rights a principal holds on one brain, ready for many lookups.
#[derive(Debug, Clone)]
pub struct Access {
    admin: bool,
    grants: Vec<(String, Level)>,
    /// `None` = no cap. `Some(vec)` = capped by these entries.
    cap: Option<Vec<(String, Level)>>,
    can_write: bool,
}

impl Access {
    pub fn new(principal: &Principal, brain_id: &str, grants: Vec<(String, Level)>) -> Self {
        let cap = principal.restrictions.as_ref().map(|rs| {
            rs.iter().filter(|r| r.brain_id == brain_id).map(|r| (r.path.clone(), r.level)).collect()
        });
        Access { admin: principal.is_admin(), grants, cap, can_write: principal.can_write }
    }

    /// The same rights without what the administrator role adds: only the
    /// grants count. Used where administrators run an instance without
    /// being given its contents (open registration).
    pub fn without_admin_rights(mut self) -> Self {
        self.admin = false;
        self
    }

    /// Level the *user* holds, ignoring any delegated cap.
    pub fn user_level(&self, path: &str) -> Level {
        if self.admin {
            Level::Owner
        } else {
            resolve(self.grants.iter().map(|(p, l)| (p.as_str(), *l)), path)
        }
    }

    /// Effective level: the user's level, capped by the token restriction.
    pub fn level(&self, path: &str) -> Level {
        let mut level = self.user_level(path);
        if let Some(cap) = &self.cap {
            // Delegated clients never get owner-level powers.
            let capped = resolve(cap.iter().map(|(p, l)| (p.as_str(), *l)), path).min(Level::Editor);
            level = level.min(capped);
        }
        if !self.can_write {
            level = level.min(Level::Read);
        }
        level
    }

    pub fn can(&self, path: &NotePath, action: Action) -> bool {
        self.level(path.as_str()).allows(action)
    }

    pub fn can_read(&self, path: &str) -> bool {
        self.level(path) >= Level::Read
    }

    /// A folder is listed when it is readable or leads to something readable.
    pub fn can_see_dir(&self, path: &str) -> bool {
        if self.can_read(path) {
            return true;
        }
        let user_side =
            self.admin || has_visible_descendant(self.grants.iter().map(|(p, l)| (p.as_str(), *l)), path);
        let cap_side = match &self.cap {
            None => true,
            Some(cap) => {
                has_visible_descendant(cap.iter().map(|(p, l)| (p.as_str(), *l)), path)
                    || resolve(cap.iter().map(|(p, l)| (p.as_str(), *l)), path) >= Level::Read
            }
        };
        if !(user_side && cap_side) {
            return false;
        }
        // Both sides have something below; make sure at least one concrete
        // root is readable by both.
        self.readable_roots().iter().any(|r| is_prefix(path, r))
    }

    /// True when the principal can read at least something in the brain.
    pub fn any(&self) -> bool {
        !self.readable_roots().is_empty()
    }

    /// Minimal set of folders the principal can read (candidates only; nested
    /// `none` entries are still honored by [`Access::level`]).
    pub fn readable_roots(&self) -> Vec<String> {
        let mut candidates: Vec<String> = Vec::new();
        if self.admin {
            candidates.push(String::new());
        }
        candidates.extend(self.grants.iter().map(|(p, _)| p.clone()));
        if let Some(cap) = &self.cap {
            candidates.extend(cap.iter().map(|(p, _)| p.clone()));
        }
        candidates.sort();
        candidates.dedup();
        let readable: Vec<String> = candidates.into_iter().filter(|p| self.can_read(p)).collect();
        readable.iter().filter(|p| !readable.iter().any(|q| q != *p && is_prefix(q, p))).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn principal(role: Role, restrictions: Option<Vec<Restriction>>) -> Principal {
        Principal {
            user_id: "u".into(),
            user_name: "U".into(),
            role,
            via: Via::Web,
            client: None,
            restrictions,
            authorization: None,
            can_write: true,
            keys: None,
        }
    }

    #[test]
    fn longest_prefix_wins() {
        let g = [("", Level::Read), ("Clients", Level::Editor), ("Clients/Secret", Level::None)];
        assert_eq!(resolve(g, "x.md"), Level::Read);
        assert_eq!(resolve(g, "Clients/a.md"), Level::Editor);
        assert_eq!(resolve(g, "Clients/Secret/a.md"), Level::None);
        assert_eq!(resolve(g, "ClientsOld/a.md"), Level::Read);
        assert_eq!(resolve([("A", Level::Read)], "B/x"), Level::None);
    }

    #[test]
    fn admin_sees_everything() {
        let a = Access::new(&principal(Role::Admin, None), "b", vec![]);
        assert_eq!(a.level("anything"), Level::Owner);
        assert_eq!(a.readable_roots(), vec![String::new()]);
    }

    #[test]
    fn admin_without_admin_rights_is_a_member() {
        let admin = principal(Role::Admin, None);
        let a = Access::new(&admin, "b", vec![]).without_admin_rights();
        assert_eq!(a.level("anything"), Level::None);
        assert!(!a.any());
        assert!(!a.can_see_dir(""));
        let a = Access::new(&admin, "b", vec![("Shared".into(), Level::Read)]).without_admin_rights();
        assert_eq!(a.level("Shared/x.md"), Level::Read);
        assert_eq!(a.level("x.md"), Level::None);
        assert_eq!(a.readable_roots(), vec!["Shared".to_string()]);
    }

    #[test]
    fn parent_of_granted_folder_is_visible_but_not_readable() {
        let a = Access::new(&principal(Role::Guest, None), "b", vec![("Clients/Martin".into(), Level::Read)]);
        assert!(a.can_see_dir("Clients"));
        assert!(a.can_see_dir(""));
        assert!(!a.can_read("Clients"));
        assert!(!a.can_see_dir("Finance"));
        assert!(a.can_read("Clients/Martin/brief.md"));
    }

    #[test]
    fn restriction_caps_user_rights() {
        let r = vec![
            Restriction { brain_id: "b".into(), path: "Clients".into(), level: Level::Editor },
            Restriction { brain_id: "b".into(), path: "Process".into(), level: Level::Read },
            Restriction { brain_id: "other".into(), path: "".into(), level: Level::Editor },
        ];
        let a = Access::new(
            &principal(Role::Member, Some(r)),
            "b",
            vec![("".into(), Level::Owner), ("Finance".into(), Level::Owner)],
        );
        assert_eq!(a.level("Clients/x.md"), Level::Editor);
        assert_eq!(a.level("Process/x.md"), Level::Read);
        assert_eq!(a.level("Finance/x.md"), Level::None);
        assert_eq!(a.level("root.md"), Level::None);
        assert!(a.can_see_dir(""));
        assert!(!a.can_see_dir("Finance"));
        let mut roots = a.readable_roots();
        roots.sort();
        assert_eq!(roots, vec!["Clients".to_string(), "Process".to_string()]);
    }

    #[test]
    fn restriction_never_exceeds_user() {
        let r = vec![Restriction { brain_id: "b".into(), path: "".into(), level: Level::Owner }];
        let a = Access::new(&principal(Role::Member, Some(r)), "b", vec![("Clients".into(), Level::Read)]);
        assert_eq!(a.level("Clients/x.md"), Level::Read);
        assert_eq!(a.level("Finance/x.md"), Level::None);
        // Even an admin's delegate is capped at editor.
        let r = vec![Restriction { brain_id: "b".into(), path: "".into(), level: Level::Owner }];
        let a = Access::new(&principal(Role::Admin, Some(r)), "b", vec![]);
        assert_eq!(a.level("x"), Level::Editor);
    }

    #[test]
    fn read_only_scope() {
        let mut p = principal(
            Role::Member,
            Some(vec![Restriction { brain_id: "b".into(), path: "".into(), level: Level::Editor }]),
        );
        p.can_write = false;
        let a = Access::new(&p, "b", vec![("".into(), Level::Owner)]);
        assert_eq!(a.level("x"), Level::Read);
    }
}
