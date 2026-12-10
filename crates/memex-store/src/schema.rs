//! Ordered list of migrations. Never edit a published entry: append a new one.

pub const MIGRATIONS: &[&str] = &[
    // 1 — initial schema
    r#"
    CREATE TABLE users (
        id            TEXT PRIMARY KEY,
        email         TEXT NOT NULL UNIQUE COLLATE NOCASE,
        name          TEXT NOT NULL,
        password_hash TEXT NOT NULL,
        role          TEXT NOT NULL CHECK (role IN ('admin','member','guest')),
        locale        TEXT NOT NULL DEFAULT 'en',
        disabled      INTEGER NOT NULL DEFAULT 0,
        created_at    INTEGER NOT NULL
    );

    CREATE TABLE sessions (
        token_hash TEXT PRIMARY KEY,
        user_id    TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        created_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        user_agent TEXT NOT NULL DEFAULT ''
    );
    CREATE INDEX sessions_user ON sessions(user_id);

    CREATE TABLE brains (
        id         TEXT PRIMARY KEY,
        slug       TEXT NOT NULL UNIQUE,
        name       TEXT NOT NULL,
        created_by TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        seq        INTEGER NOT NULL DEFAULT 0
    );

    CREATE TABLE grants (
        brain_id TEXT NOT NULL REFERENCES brains(id) ON DELETE CASCADE,
        path     TEXT NOT NULL,
        user_id  TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        level    TEXT NOT NULL CHECK (level IN ('none','read','editor','owner')),
        PRIMARY KEY (brain_id, path, user_id)
    );
    CREATE INDEX grants_user ON grants(user_id, brain_id);

    CREATE TABLE invitations (
        id         TEXT PRIMARY KEY,
        token_hash TEXT NOT NULL UNIQUE,
        role       TEXT NOT NULL,
        grants     TEXT NOT NULL DEFAULT '[]',
        email      TEXT,
        created_by TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        max_uses   INTEGER NOT NULL DEFAULT 1,
        uses       INTEGER NOT NULL DEFAULT 0,
        revoked    INTEGER NOT NULL DEFAULT 0
    );

    CREATE TABLE password_resets (
        token_hash TEXT PRIMARY KEY,
        user_id    TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        expires_at INTEGER NOT NULL,
        used       INTEGER NOT NULL DEFAULT 0
    );

    CREATE TABLE files (
        brain_id   TEXT NOT NULL REFERENCES brains(id) ON DELETE CASCADE,
        path       TEXT NOT NULL,
        hash       TEXT NOT NULL,
        size       INTEGER NOT NULL,
        seq        INTEGER NOT NULL,
        deleted    INTEGER NOT NULL DEFAULT 0,
        updated_by TEXT,
        updated_at INTEGER NOT NULL,
        PRIMARY KEY (brain_id, path)
    );

    CREATE TABLE changes (
        brain_id    TEXT NOT NULL REFERENCES brains(id) ON DELETE CASCADE,
        seq         INTEGER NOT NULL,
        path        TEXT NOT NULL,
        op          TEXT NOT NULL CHECK (op IN ('put','delete')),
        hash        TEXT,
        prev_hash   TEXT,
        size        INTEGER NOT NULL DEFAULT 0,
        blob_oid    TEXT,
        author_id   TEXT,
        author_name TEXT NOT NULL DEFAULT '',
        via         TEXT NOT NULL,
        client      TEXT,
        commit_oid  TEXT,
        at          INTEGER NOT NULL,
        PRIMARY KEY (brain_id, seq)
    );
    CREATE INDEX changes_path ON changes(brain_id, path, seq);
    CREATE INDEX changes_hash ON changes(brain_id, hash);

    CREATE TABLE links (
        brain_id TEXT NOT NULL REFERENCES brains(id) ON DELETE CASCADE,
        src_path TEXT NOT NULL,
        target   TEXT NOT NULL,
        PRIMARY KEY (brain_id, src_path, target)
    );

    CREATE TABLE devices (
        id         TEXT PRIMARY KEY,
        user_id    TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        name       TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        last_seen  INTEGER NOT NULL
    );

    CREATE TABLE oauth_clients (
        client_id     TEXT PRIMARY KEY,
        kind          TEXT NOT NULL CHECK (kind IN ('dcr','cimd')),
        name          TEXT NOT NULL,
        redirect_uris TEXT NOT NULL,
        metadata      TEXT NOT NULL DEFAULT '{}',
        created_at    INTEGER NOT NULL,
        fetched_at    INTEGER NOT NULL DEFAULT 0
    );

    CREATE TABLE oauth_authorizations (
        id         TEXT PRIMARY KEY,
        user_id    TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        client_id  TEXT NOT NULL,
        client_name TEXT NOT NULL,
        scope      TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        last_used  INTEGER NOT NULL DEFAULT 0,
        revoked    INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX oauth_authorizations_user ON oauth_authorizations(user_id);

    CREATE TABLE oauth_authorization_scopes (
        authorization_id TEXT NOT NULL REFERENCES oauth_authorizations(id) ON DELETE CASCADE,
        brain_id         TEXT NOT NULL,
        path             TEXT NOT NULL,
        level            TEXT NOT NULL,
        PRIMARY KEY (authorization_id, brain_id, path)
    );

    CREATE TABLE oauth_codes (
        code_hash        TEXT PRIMARY KEY,
        authorization_id TEXT NOT NULL REFERENCES oauth_authorizations(id) ON DELETE CASCADE,
        client_id        TEXT NOT NULL,
        redirect_uri     TEXT NOT NULL,
        challenge        TEXT NOT NULL,
        resource         TEXT,
        expires_at       INTEGER NOT NULL,
        used             INTEGER NOT NULL DEFAULT 0
    );

    CREATE TABLE oauth_tokens (
        id               TEXT PRIMARY KEY,
        authorization_id TEXT NOT NULL REFERENCES oauth_authorizations(id) ON DELETE CASCADE,
        access_hash      TEXT NOT NULL UNIQUE,
        refresh_hash     TEXT NOT NULL UNIQUE,
        access_expires   INTEGER NOT NULL,
        refresh_expires  INTEGER NOT NULL,
        refresh_used     INTEGER NOT NULL DEFAULT 0,
        created_at       INTEGER NOT NULL
    );

    CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );

    CREATE TABLE audit_log (
        id      INTEGER PRIMARY KEY AUTOINCREMENT,
        at      INTEGER NOT NULL,
        user_id TEXT,
        actor   TEXT NOT NULL DEFAULT '',
        client  TEXT,
        action  TEXT NOT NULL,
        target  TEXT NOT NULL DEFAULT '',
        detail  TEXT NOT NULL DEFAULT ''
    );

    CREATE TABLE notify_channels (
        id         TEXT PRIMARY KEY,
        kind       TEXT NOT NULL,
        name       TEXT NOT NULL,
        config     TEXT NOT NULL DEFAULT '{}',
        enabled    INTEGER NOT NULL DEFAULT 1,
        created_at INTEGER NOT NULL
    );

    -- Where a user can be reached on a given kind of channel
    -- (e-mail address, phone number, Telegram chat id, webhook URL).
    CREATE TABLE user_contacts (
        user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        kind    TEXT NOT NULL,
        address TEXT NOT NULL,
        PRIMARY KEY (user_id, kind)
    );

    -- Which channels a user wants for each type of notification.
    CREATE TABLE notify_prefs (
        user_id    TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        event      TEXT NOT NULL,
        channel_id TEXT NOT NULL REFERENCES notify_channels(id) ON DELETE CASCADE,
        PRIMARY KEY (user_id, event, channel_id)
    );
    "#,
    // 2 — embedding vectors of note chunks (semantic search)
    r#"
    -- A rowid table on purpose: a kilobyte-sized vector stays inline in the
    -- row, where a WITHOUT ROWID table would push it to overflow pages.
    CREATE TABLE embeddings (
        brain_id   TEXT NOT NULL REFERENCES brains(id) ON DELETE CASCADE,
        path       TEXT NOT NULL,
        -- Position of the chunk in the note, from 0.
        chunk      INTEGER NOT NULL,
        -- Byte range of the chunk in the note it was cut from.
        start_byte INTEGER NOT NULL,
        end_byte   INTEGER NOT NULL,
        -- Content hash of the note when it was embedded.
        hash       TEXT NOT NULL,
        -- Model that produced the vector; other models' rows are stale.
        model      TEXT NOT NULL,
        -- L2-normalized, little-endian f32.
        vector     BLOB NOT NULL,
        PRIMARY KEY (brain_id, path, chunk)
    );
    -- Answers "which notes are embedded, at which hash, by which model"
    -- without reading a single vector.
    CREATE INDEX embeddings_state ON embeddings(brain_id, chunk, path, hash, model);
    "#,
    // 3 — renames in the change log
    r#"
    -- Set on the two entries of a rename: the put says where the file came
    -- from, the delete where it went. NULL for every other change.
    ALTER TABLE changes ADD COLUMN moved_from TEXT;
    ALTER TABLE changes ADD COLUMN moved_to TEXT;
    "#,
    // 4 — a consent may let its client create brains
    r#"
    ALTER TABLE oauth_authorizations ADD COLUMN create_brains INTEGER NOT NULL DEFAULT 0;
    "#,
    // 5 — open registration (e-mail confirmation) and per-account quotas
    r#"
    -- 0 until the person has opened the link sent to their address. Only
    -- accounts created by open registration start unconfirmed; an account
    -- that is not confirmed cannot sign in and is purged after two days.
    ALTER TABLE users ADD COLUMN verified INTEGER NOT NULL DEFAULT 1;

    -- Links proving that a person reads an address: the account's own at
    -- sign-up, a new one when they change it. One live link per account.
    CREATE TABLE email_verifications (
        token_hash TEXT PRIMARY KEY,
        user_id    TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        email      TEXT NOT NULL,
        expires_at INTEGER NOT NULL
    );
    CREATE INDEX email_verifications_user ON email_verifications(user_id);

    -- A folder shared with an address that has no confirmed account yet.
    -- It becomes a grant when an account confirms that address.
    CREATE TABLE pending_shares (
        id         TEXT PRIMARY KEY,
        brain_id   TEXT NOT NULL REFERENCES brains(id) ON DELETE CASCADE,
        path       TEXT NOT NULL,
        email      TEXT NOT NULL COLLATE NOCASE,
        level      TEXT NOT NULL CHECK (level IN ('read','editor')),
        created_by TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        created_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        UNIQUE (brain_id, path, email)
    );
    CREATE INDEX pending_shares_email ON pending_shares(email);

    -- Total size of the brain's current files, kept in step with the file
    -- index, so a storage quota is checked without adding up every row.
    ALTER TABLE brains ADD COLUMN bytes INTEGER NOT NULL DEFAULT 0;
    UPDATE brains SET bytes = (
        SELECT COALESCE(SUM(size), 0) FROM files WHERE files.brain_id = brains.id AND files.deleted = 0
    );
    CREATE INDEX brains_creator ON brains(created_by);
    "#,
    // 6 — encryption at rest, chosen per brain
    r#"
    -- The key pair of an account. The private key is stored twice, each
    -- time encrypted: under a key derived from the password (`key_salt` is
    -- the salt of that derivation) and, once the person has been shown
    -- their recovery key, under that key.
    ALTER TABLE users ADD COLUMN public_key BLOB;
    ALTER TABLE users ADD COLUMN key_salt BLOB;
    ALTER TABLE users ADD COLUMN wrapped_key BLOB;
    ALTER TABLE users ADD COLUMN recovery_wrapped_key BLOB;
    -- 1 once the person confirmed having saved their recovery key.
    ALTER TABLE users ADD COLUMN recovery_confirmed INTEGER NOT NULL DEFAULT 0;

    -- What lets a session open encrypted brains, encrypted under the
    -- session token (of which only the hash is stored).
    ALTER TABLE sessions ADD COLUMN key_handle BLOB;
    -- The same for AI connections, under the code and each token.
    ALTER TABLE oauth_codes ADD COLUMN key_handle BLOB;
    ALTER TABLE oauth_tokens ADD COLUMN access_handle BLOB;
    ALTER TABLE oauth_tokens ADD COLUMN refresh_handle BLOB;

    -- '' for a brain stored in clear, 'encrypted' for an encrypted one,
    -- 'converting' while an encrypted copy of a clear brain is being made.
    ALTER TABLE brains ADD COLUMN enc_state TEXT NOT NULL DEFAULT '';
    ALTER TABLE brains ADD COLUMN key_check BLOB;

    -- The key of an encrypted brain, sealed for each member who can open it.
    CREATE TABLE brain_keys (
        brain_id TEXT NOT NULL REFERENCES brains(id) ON DELETE CASCADE,
        user_id  TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        sealed   BLOB NOT NULL,
        PRIMARY KEY (brain_id, user_id)
    );
    CREATE INDEX brain_keys_user ON brain_keys(user_id);

    -- Members an encrypted brain was shared with who have no sealed copy of
    -- its key yet. A member who holds the key makes it at their next request.
    CREATE TABLE brain_key_requests (
        brain_id   TEXT NOT NULL REFERENCES brains(id) ON DELETE CASCADE,
        user_id    TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (brain_id, user_id)
    );

    -- Outgoing links of the notes of encrypted brains: one encrypted list
    -- per note, in place of the rows of `links`.
    CREATE TABLE sealed_links (
        brain_id TEXT NOT NULL REFERENCES brains(id) ON DELETE CASCADE,
        src_path TEXT NOT NULL,
        targets  BLOB NOT NULL,
        PRIMARY KEY (brain_id, src_path)
    );
    "#,
    // 7 — saves of the editor make one entry of the history
    r#"
    -- `autosave` is set on a change made by a save of the editor: the time
    -- at which the entry of the history it belongs to began.
    ALTER TABLE changes ADD COLUMN autosave INTEGER;
    -- 1 once a later save of the same entry took its place. The row stays
    -- in the log, where sync cursors and versions read by their hash find
    -- it; it is no longer an entry of the history.
    ALTER TABLE changes ADD COLUMN superseded INTEGER NOT NULL DEFAULT 0;
    -- 1 while the version was given to nobody but the one who wrote it.
    -- Only such a row is ever removed from the log.
    ALTER TABLE changes ADD COLUMN unread INTEGER NOT NULL DEFAULT 0;
    CREATE INDEX changes_unread ON changes(brain_id, path) WHERE unread = 1;
    "#,
    // 8 — when notes were last read (demotion by use)
    r#"
    -- When a note of a brain stored in clear was last read through Memex,
    -- by a person or an AI client, and how many times. Written in batches,
    -- so the latest reads may be missing after a crash. Nothing is kept
    -- for encrypted brains: which notes are read, and when, is not on
    -- their disk today.
    CREATE TABLE file_reads (
        brain_id TEXT NOT NULL REFERENCES brains(id) ON DELETE CASCADE,
        path     TEXT NOT NULL,
        read_at  INTEGER NOT NULL,
        reads    INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (brain_id, path)
    );
    "#,
    // 9 — integrations: API keys and one-time login links
    r#"
    -- A key of the REST API. Only the SHA-256 of the key is kept. A key
    -- acts as the account that created it, within its scopes and grants.
    CREATE TABLE api_keys (
        id           TEXT PRIMARY KEY,
        key_hash     TEXT NOT NULL UNIQUE,
        name         TEXT NOT NULL,
        created_by   TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        scopes       TEXT NOT NULL,
        created_at   INTEGER NOT NULL,
        last_used_at INTEGER
    );
    CREATE INDEX api_keys_owner ON api_keys(created_by);

    -- The folders a key may touch, like the folders of an OAuth consent.
    CREATE TABLE api_key_grants (
        key_id   TEXT NOT NULL REFERENCES api_keys(id) ON DELETE CASCADE,
        brain_id TEXT NOT NULL REFERENCES brains(id) ON DELETE CASCADE,
        path     TEXT NOT NULL,
        level    TEXT NOT NULL CHECK (level IN ('read','editor')),
        PRIMARY KEY (key_id, brain_id, path)
    );

    -- Which API key made an invitation, and which accounts were created
    -- from such invitations: the only accounts a key may make login links
    -- for.
    CREATE TABLE invitation_origins (
        invitation_id TEXT PRIMARY KEY REFERENCES invitations(id) ON DELETE CASCADE,
        key_id        TEXT NOT NULL
    );
    CREATE TABLE user_origins (
        user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
        key_id  TEXT NOT NULL
    );

    -- Links that sign one account in, once. Only the hash of the token is
    -- kept.
    CREATE TABLE login_links (
        token_hash TEXT PRIMARY KEY,
        id         TEXT NOT NULL,
        user_id    TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        redirect   TEXT NOT NULL,
        created_by TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        used_at    INTEGER
    );
    "#,
    // 10
    r#"
    -- Outgoing webhooks: where to tell that something changed under a
    -- folder. The secret signs each delivery, so it is kept as given.
    CREATE TABLE webhooks (
        id          TEXT PRIMARY KEY,
        user_id     TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        key_id      TEXT REFERENCES api_keys(id) ON DELETE CASCADE,
        brain_id    TEXT NOT NULL REFERENCES brains(id) ON DELETE CASCADE,
        path        TEXT NOT NULL,
        url         TEXT NOT NULL,
        secret      TEXT NOT NULL,
        created_at  INTEGER NOT NULL,
        failures    INTEGER NOT NULL DEFAULT 0,
        disabled_at INTEGER,
        last_status TEXT,
        last_at     INTEGER
    );
    CREATE INDEX webhooks_brain ON webhooks(brain_id);
    CREATE INDEX webhooks_owner ON webhooks(user_id);
    "#,
    // 11 — what a confirmation link confirms; invitations sent by the server
    r#"
    -- A sign-up link carries the name, password and language typed with
    -- it: opening it confirms exactly those, whoever signed up with the
    -- same address before or after. The account itself holds no password
    -- (an empty hash) until one of its links is opened. Links that only
    -- confirm an address (a change of address, an account created from an
    -- invitation) leave the three columns empty.
    ALTER TABLE email_verifications ADD COLUMN name TEXT;
    ALTER TABLE email_verifications ADD COLUMN password_hash TEXT;
    ALTER TABLE email_verifications ADD COLUMN locale TEXT;
    ALTER TABLE email_verifications ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0;

    -- The invitation an unconfirmed account was created from. Its grants
    -- are handed out when the address is confirmed, not before.
    ALTER TABLE users ADD COLUMN pending_invitation TEXT;

    -- A second token of the invitation, known only to the mailbox the
    -- server sent it to: its author is shown the other one. Coming with
    -- this token proves that the person reads that address.
    ALTER TABLE invitations ADD COLUMN mail_token_hash TEXT;
    CREATE UNIQUE INDEX invitations_mail_token ON invitations(mail_token_hash)
     WHERE mail_token_hash IS NOT NULL;
    "#,
    // 12 — brains the administrator role never opens
    r#"
    -- 1 for an account created while anyone could sign up (`registration`
    -- was `open`), and for a brain created then or by such an account.
    -- These people are strangers to whoever runs the instance: the
    -- administrator role does not open their brains, and closing
    -- registration afterwards does not change that. Never reset.
    ALTER TABLE users ADD COLUMN joined_open INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE brains ADD COLUMN private_from_admins INTEGER NOT NULL DEFAULT 0;
    -- What exists while registration is open was out of the role's reach
    -- until now, and stays so.
    UPDATE users SET joined_open = 1
     WHERE EXISTS (SELECT 1 FROM settings WHERE key = 'registration' AND value = 'open');
    UPDATE brains SET private_from_admins = 1
     WHERE EXISTS (SELECT 1 FROM settings WHERE key = 'registration' AND value = 'open');
    -- Decided by the database itself, so that no way of creating an
    -- account or a brain can forget it.
    CREATE TRIGGER users_joined_open AFTER INSERT ON users
    WHEN EXISTS (SELECT 1 FROM settings WHERE key = 'registration' AND value = 'open')
    BEGIN
        UPDATE users SET joined_open = 1 WHERE id = NEW.id;
    END;
    CREATE TRIGGER brains_private_from_admins AFTER INSERT ON brains
    WHEN EXISTS (SELECT 1 FROM settings WHERE key = 'registration' AND value = 'open')
      OR EXISTS (SELECT 1 FROM users WHERE id = NEW.created_by AND joined_open = 1)
    BEGIN
        UPDATE brains SET private_from_admins = 1 WHERE id = NEW.id;
    END;
    -- Remembers that registration was open at some point: what the audit
    -- log says of other people's brains stays hidden from then on.
    INSERT OR IGNORE INTO settings(key, value)
    SELECT 'registration_was_open', 'true'
     WHERE EXISTS (SELECT 1 FROM settings WHERE key = 'registration' AND value = 'open');
    CREATE TRIGGER registration_opened AFTER INSERT ON settings
    WHEN NEW.key = 'registration' AND NEW.value = 'open'
    BEGIN
        -- Written so that it cannot conflict: inside a trigger, the
        -- conflict clause of the statement that fired it would apply.
        INSERT INTO settings(key, value)
        SELECT 'registration_was_open', 'true'
         WHERE NOT EXISTS (SELECT 1 FROM settings WHERE key = 'registration_was_open');
    END;
    CREATE TRIGGER registration_reopened AFTER UPDATE ON settings
    WHEN NEW.key = 'registration' AND NEW.value = 'open'
    BEGIN
        -- Written so that it cannot conflict: inside a trigger, the
        -- conflict clause of the statement that fired it would apply.
        INSERT INTO settings(key, value)
        SELECT 'registration_was_open', 'true'
         WHERE NOT EXISTS (SELECT 1 FROM settings WHERE key = 'registration_was_open');
    END;
    "#,
];
