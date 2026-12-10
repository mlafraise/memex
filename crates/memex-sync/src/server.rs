//! Server side of the protocol.

use crate::protocol::*;
use memex_core::{ChangeOp, Error, ErrorKind, Level, Principal, Result};
use memex_service::{Service, WriteMode, WriteOutcome};

/// Fingerprint of what `p` may see in the brain. Any change of role, grant
/// or delegated restriction produces a different value.
fn scope(svc: &Service, p: &Principal, brain_id: &str) -> Result<String> {
    let mut grants = svc.store.user_grants(brain_id, &p.user_id)?;
    grants.sort();
    let caps: Vec<(String, &str)> = p
        .restrictions
        .iter()
        .flatten()
        .filter(|r| r.brain_id == brain_id)
        .map(|r| (r.path.clone(), r.level.as_str()))
        .collect();
    let grants: Vec<(String, &str)> = grants.iter().map(|(path, l)| (path.clone(), l.as_str())).collect();
    // An administrator whose role opens nothing here (open registration)
    // has another scope than one who reads everything.
    let role = if p.is_admin() && !svc.admin_reads(p, brain_id) { "admin-scoped" } else { p.role.as_str() };
    let material = serde_json::json!({
        "role": role,
        "grants": grants,
        "caps": if p.restrictions.is_some() { Some(caps) } else { None },
        "write": p.can_write,
    });
    Ok(blake3::hash(material.to_string().as_bytes()).to_hex()[..16].to_string())
}

/// The caller's effective level at every folder where it can change: the
/// root, each of its grants and each delegated restriction. Resolving a path
/// against this list (longest folder wins) gives the level the server itself
/// would compute, because the level is constant between two listed folders.
///
/// With one exception: a folder the caller is denied is not named, unless
/// a folder listed below it is readable (its name is then known already).
/// The list would otherwise tell the names of the folders hidden from the
/// caller, which nothing else does. A client therefore resolves a path in
/// such a folder to the level of the folder above. Nothing can be read
/// that way — the server decides on its own — and what a client writes
/// there is refused like any write it has no right to make.
fn access_entries(
    svc: &Service,
    p: &Principal,
    brain_id: &str,
    access: &memex_core::perm::Access,
) -> Result<Vec<AccessEntry>> {
    let mut paths = std::collections::BTreeSet::from([String::new()]);
    // Grants and restrictions name folders as they are stored.
    let encrypted = svc.store.brain_encrypted(brain_id)?;
    if encrypted || !svc.admin_reads(p, brain_id) {
        for (path, _) in svc.store.user_grants(brain_id, &p.user_id)? {
            paths.insert(svc.plain_path(brain_id, path)?);
        }
    }
    for r in p.restrictions.iter().flatten().filter(|r| r.brain_id == brain_id) {
        paths.insert(svc.plain_path(brain_id, r.path.clone())?);
    }
    let entries: Vec<AccessEntry> =
        paths.into_iter().map(|path| AccessEntry { level: access.level(&path), path }).collect();
    let named = |entry: &AccessEntry| {
        entry.level >= Level::Read
            || entry.path.is_empty()
            || entries.iter().any(|below| {
                below.level >= Level::Read
                    && below.path != entry.path
                    && memex_core::path::is_prefix(&entry.path, &below.path)
            })
    };
    Ok(entries.iter().filter(|entry| named(entry)).cloned().collect())
}

/// Full listing of what the caller can see. Used for the first sync and
/// whenever the scope fingerprint changes.
pub fn snapshot(svc: &Service, p: &Principal, brain: &str) -> Result<Snapshot> {
    let (b, access) = svc.open_brain(p, brain)?;
    // Read the sequence number first: anything committed while we list is
    // then picked up again by the next incremental pull.
    let seq = b.seq;
    svc.mark_listed(&b.id)?;
    let files = svc
        .tree(p, &b.id)?
        .into_iter()
        .filter(|e| !e.is_dir)
        .map(|e| FileEntry {
            path: e.path,
            hash: e.hash.unwrap_or_default(),
            size: e.size,
            author_name: e.updated_by,
            at: Some(e.updated_at),
        })
        .collect();
    Ok(Snapshot {
        protocol: PROTOCOL_VERSION,
        seq,
        scope: scope(svc, p, &b.id)?,
        roots: access.readable_roots(),
        files,
        access: access_entries(svc, p, &b.id, &access)?,
    })
}

/// Changes after `since` that the caller can see.
pub fn changes(svc: &Service, p: &Principal, brain: &str, since: i64, limit: i64) -> Result<ChangesPage> {
    let (b, _) = svc.open_brain(p, brain)?;
    let (list, cursor) = svc.changes_since(p, &b.id, since, limit)?;
    let latest = svc.store.get_brain(&b.id)?.map(|x| x.seq).unwrap_or(cursor);
    Ok(ChangesPage {
        scope: scope(svc, p, &b.id)?,
        changes: list
            .into_iter()
            .map(|c| ChangeEntry {
                seq: c.seq,
                path: c.path,
                op: if c.op == ChangeOp::Delete { Op::Delete } else { Op::Put },
                hash: c.hash,
                size: c.size,
                moved_from: c.moved_from,
                moved_to: c.moved_to,
                author_name: Some(c.author_name),
                via: Some(c.via),
                client: c.client,
                at: Some(c.at),
            })
            .collect(),
        cursor,
        more: cursor < latest,
    })
}

/// Content of `path` at version `hash` (current or past).
pub fn blob(svc: &Service, p: &Principal, brain: &str, path: &str, hash: &str) -> Result<Vec<u8>> {
    svc.read_by_hash(p, brain, path, hash)
}

fn error_result(path: &str, e: Error) -> PushResult {
    // Internal details stay on the server.
    let message = if e.kind == ErrorKind::Internal { "internal server error".to_string() } else { e.message };
    PushResult::Error { path: path.to_string(), code: e.code, message }
}

/// Most ops accepted in one push request.
pub const MAX_PUSH_OPS: usize = 2000;
/// Most devices remembered per user.
const MAX_DEVICES: i64 = 100;

fn apply(svc: &Service, p: &Principal, brain_id: &str, op: &PushOp) -> PushResult {
    match op {
        PushOp::Put { path, base, content } => {
            let Some(bytes) = decode(content) else {
                return error_result(path, Error::invalid("error-invalid", "content is not valid base64"));
            };
            match svc.write(p, brain_id, path, bytes, WriteMode::Merge { base: base.clone() }) {
                Ok(WriteOutcome::Written { meta }) | Ok(WriteOutcome::Unchanged { meta }) => {
                    PushResult::Ok { path: path.clone(), hash: Some(meta.hash) }
                }
                Ok(WriteOutcome::Merged { meta, content }) => {
                    PushResult::Merged { path: path.clone(), hash: meta.hash, content: encode(&content) }
                }
                Ok(WriteOutcome::Conflict { meta, conflict_path, conflict_meta }) => PushResult::Conflict {
                    path: path.clone(),
                    server_hash: meta.hash,
                    conflict_path,
                    conflict_hash: conflict_meta.hash,
                },
                Err(e) => error_result(path, e),
            }
        }
        PushOp::Delete { path, base } => match svc.stat(p, brain_id, path) {
            // Already gone: nothing to do.
            Err(e) if e.kind == ErrorKind::NotFound => PushResult::Ok { path: path.clone(), hash: None },
            Err(e) => error_result(path, e),
            // Someone changed it since the client last saw it: keep it.
            Ok(meta) if base.as_deref() != Some(meta.hash.as_str()) => {
                PushResult::Kept { path: path.clone(), server_hash: meta.hash }
            }
            Ok(meta) => match svc.delete(p, brain_id, path, Some(&meta.hash)) {
                Ok(_) => PushResult::Ok { path: path.clone(), hash: None },
                Err(e) if e.kind == ErrorKind::Conflict => match svc.stat(p, brain_id, path) {
                    Ok(now) => PushResult::Kept { path: path.clone(), server_hash: now.hash },
                    Err(_) => PushResult::Ok { path: path.clone(), hash: None },
                },
                Err(e) => error_result(path, e),
            },
        },
    }
}

/// Applies local changes of a client. Each op succeeds or fails on its own;
/// the response reports them in order.
pub fn push(svc: &Service, p: &Principal, brain: &str, req: &PushRequest) -> Result<PushResponse> {
    let (b, _) = svc.open_brain(p, brain)?;
    if req.ops.len() > MAX_PUSH_OPS {
        return Err(Error::invalid("error-invalid", "too many operations in one push"));
    }
    if let Some(id) = req.device_id.as_deref().filter(|id| !id.is_empty() && id.len() <= 64) {
        let known = svc.store.list_devices(&p.user_id)?.iter().any(|d| d.id == id);
        if known || svc.store.count_devices(&p.user_id)? < MAX_DEVICES {
            let name: String = req.device_name.as_deref().unwrap_or("device").chars().take(80).collect();
            svc.store.touch_device(id, &p.user_id, &name)?;
        }
    }
    let results = req.ops.iter().map(|op| apply(svc, p, &b.id, op)).collect();
    let seq = svc.store.get_brain(&b.id)?.map(|x| x.seq).unwrap_or(b.seq);
    Ok(PushResponse { results, seq })
}
