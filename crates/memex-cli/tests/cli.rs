//! Drives the real `memex` binary through its scriptable subcommands, in a
//! temporary directory. Nothing here needs root, systemd or the network.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Instance {
    dir: tempfile::TempDir,
}

impl Instance {
    fn new() -> Instance {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::write(
            dir.path().join("config.toml"),
            format!("data_dir = \"{}\"\npublic_url = \"https://brain.example.com\"\n", data.display()),
        )
        .unwrap();
        Instance { dir }
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn config(&self) -> PathBuf {
        self.dir.path().join("config.toml")
    }

    fn memex(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_memex"))
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("MEMEX_CONFIG", self.config())
            // English unless a call says otherwise, whatever an earlier call chose.
            .env("MEMEX_LANG", "en")
            // Never reach the Internet from tests.
            .env("MEMEX_UPDATE_URL", "http://127.0.0.1:1/feed")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.memex(args);
        assert!(out.status.success(), "memex {args:?} failed: {}", text(&out));
        text(&out)
    }

    fn fails(&self, args: &[&str]) -> String {
        let out = self.memex(args);
        assert!(!out.status.success(), "memex {args:?} should fail: {}", text(&out));
        text(&out)
    }
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

fn value_after<'a>(text: &'a str, marker: &str) -> &'a str {
    text.split(marker)
        .nth(1)
        .unwrap_or_else(|| panic!("no `{marker}` in {text}"))
        .split_whitespace()
        .next()
        .unwrap()
}

fn add_admin(data: &Path, email: &str) {
    let store = memex_store::Store::open(&data.join("memex.db")).unwrap();
    let user = memex_core::User {
        id: memex_core::new_id(),
        email: email.into(),
        name: "Ada".into(),
        role: memex_core::Role::Admin,
        locale: "en".into(),
        disabled: false,
        created_at: memex_core::now(),
    };
    store.create_user(&user, "hash").unwrap();
}

#[test]
fn version_and_help() {
    let i = Instance::new();
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(i.ok(&["version"]).trim(), format!("memex {version}"));
    // `--version` is what the updater runs on a freshly downloaded binary.
    assert_eq!(i.ok(&["--version"]).trim(), format!("memex {version}"));
    assert_eq!(memex_cli::update::binary_version(Path::new(env!("CARGO_BIN_EXE_memex"))).unwrap(), version);
    // Without a terminal, `memex` alone shows the help instead of the assistant.
    let help = i.ok(&[]);
    for sub in [
        "serve",
        "setup",
        "install",
        "update",
        "status",
        "backup",
        "restore",
        "reset",
        "uninstall",
        "reindex",
        "model",
        "admin-key",
        "version",
    ] {
        assert!(help.contains(sub), "{sub} missing from help:\n{help}");
    }
    let help = i.ok(&["install", "--help"]);
    for flag in [
        "--mode",
        "--domain",
        "--port",
        "--email",
        "--proxy",
        "--https",
        "--tunnel-token",
        "--data-dir",
        "--no-systemd",
        "--no-start",
        "--yes",
        "--lang",
    ] {
        assert!(help.contains(flag), "{flag} missing from install help:\n{help}");
    }
    for mode in ["ip", "domain", "tunnel-quick", "tunnel-named"] {
        assert!(help.contains(mode), "{mode}");
    }
}

#[test]
fn the_language_given_once_is_used_by_the_next_runs() {
    let i = Instance::new();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_memex"))
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("MEMEX_CONFIG", i.config())
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        text(&out)
    };
    assert!(run(&["install"]).contains("No terminal"));
    assert!(run(&["--lang", "fr", "install"]).contains("Pas de terminal"));
    assert!(run(&["install"]).contains("Pas de terminal"));
    assert!(run(&["--lang", "en", "install"]).contains("No terminal"));
    assert!(run(&["install"]).contains("No terminal"));
}

#[test]
fn commands_explain_what_is_missing_without_a_terminal() {
    let i = Instance::new();
    assert!(i.fails(&["setup"]).contains("needs a terminal"));
    assert!(i.fails(&["install"]).contains("--mode"));
    assert!(i.fails(&["--lang", "fr", "install"]).contains("Pas de terminal"));
    assert!(i.fails(&["status", "--nope"]).contains("--nope"));
    // Nothing installed yet.
    assert!(i.fails(&["backup"]).contains("No Memex data was found"));
    assert!(i.fails(&["admin-key"]).contains("No Memex data was found"));
    assert!(i.ok(&["status"]).contains("No data yet"));
    assert!(!i.data().exists(), "read-only commands must not create the data directory");
}

#[test]
fn maintenance_commands_round_trip() {
    let i = Instance::new();
    drop(memex_service::Service::open(&i.data()).unwrap());

    // No account yet: a setup key and its link.
    let out = i.ok(&["admin-key"]);
    let key = value_after(&out, "(single use): ");
    assert!(out.contains(&format!("https://brain.example.com/setup?key={key}")), "{out}");
    let store = memex_store::Store::open(&i.data().join("memex.db")).unwrap();
    assert!(memex_auth::accounts::admin_key_is_valid(&store, key).unwrap());
    drop(store);
    // `reset --password-link` does the same while nobody has signed up.
    assert!(i.ok(&["reset", "--password-link"]).contains("/setup?key="));

    add_admin(&i.data(), "ada@example.test");
    assert!(i.ok(&["admin-key"]).contains("memex reset"));
    let out = i.ok(&["reset", "--password-link"]);
    assert!(out.contains("ada@example.test"), "{out}");
    let token = value_after(&out, "/reset-password?token=");
    let store = memex_store::Store::open(&i.data().join("memex.db")).unwrap();
    assert_eq!(memex_auth::accounts::peek_password_reset(&store, token).unwrap().email, "ada@example.test");
    drop(store);
    assert!(i
        .fails(&["reset", "--password-link", "--email", "nobody@example.test"])
        .contains("nobody@example.test"));
    assert!(i.fails(&["reset"]).contains("--password-link or --erase"));

    // Status, in both languages.
    let status = i.ok(&["status"]);
    assert!(
        status.contains("Users: 1, brains: 0") && status.contains("https://brain.example.com"),
        "{status}"
    );
    assert!(status.contains("no answer"), "{status}");
    assert!(i.ok(&["--lang", "fr", "status"]).contains("Utilisateurs : 1"));

    // Backup, to the default location and to a chosen file.
    let out = i.ok(&["backup"]);
    let default = PathBuf::from(value_after(&out, "Backup written to "));
    assert!(default.starts_with(i.data().join("backups")) && default.exists(), "{out}");
    let archive = i.dir.path().join("b.tar.gz");
    i.ok(&["backup", "--output", archive.to_str().unwrap()]);

    // Restore needs --yes without a terminal, then brings the admin back.
    add_admin(&i.data(), "later@example.test");
    assert!(i.fails(&["restore", archive.to_str().unwrap()]).contains("--yes"));
    let out = i.ok(&["restore", archive.to_str().unwrap(), "--yes"]);
    assert!(out.contains("The backup was restored") && out.contains(".before-restore-"), "{out}");
    assert!(i.ok(&["status"]).contains("Users: 1,"));
    assert!(i.fails(&["restore", "/no/such/backup.tar.gz", "--yes"]).contains("/no/such/backup.tar.gz"));

    i.ok(&["reindex"]);

    // Update: mode switch, unreachable feed, nothing to roll back to.
    assert!(i.ok(&["update", "--mode", "auto"]).contains("auto"));
    assert!(i.ok(&["status"]).contains("Updates: auto"));
    assert!(i.fails(&["update", "--mode", "sometimes"]).contains("sometimes"));
    assert!(i.fails(&["update", "--check"]).contains("Could not check for updates"));
    assert!(i.fails(&["update", "--rollback", "--yes"]).contains("no previous version"));

    // Erase: both confirmations are required; a backup is taken first.
    assert!(i.fails(&["reset", "--erase"]).contains("--yes"));
    assert!(i.fails(&["reset", "--erase", "--yes"]).contains("--confirm ERASE"));
    assert!(i.ok(&["reset", "--erase", "--yes", "--confirm", "nope"]).contains("Canceled"));
    assert!(i.ok(&["status"]).contains("Users: 1,"));
    let out = i.ok(&["reset", "--erase", "--yes", "--confirm", "ERASE"]);
    assert!(out.contains("pre-erase-") && out.contains("/setup?key="), "{out}");
    assert!(i.ok(&["status"]).contains("Users: 0,"));
}

/// Like [`Instance::memex`], with the model download pointed at `model_url`.
fn memex_with_model_url(instance: &Instance, model_url: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_memex"))
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("MEMEX_CONFIG", instance.config())
        .env("MEMEX_LANG", "en")
        .env("MEMEX_UPDATE_URL", "http://127.0.0.1:1/feed")
        .env("MEMEX_MODEL_URL", model_url)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

/// Serves the files of `dir` over HTTP on a local port, for `requests` requests.
fn serve_files(dir: PathBuf, requests: usize) -> String {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().take(requests) {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut header = String::new();
            while reader.read_line(&mut header).unwrap() > 2 {
                header.clear();
            }
            let name =
                request_line.split_whitespace().nth(1).unwrap_or("/").trim_start_matches('/').to_string();
            match std::fs::read(dir.join(&name)) {
                Ok(body) if !name.contains("..") => {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    stream.write_all(head.as_bytes()).unwrap();
                    stream.write_all(&body).unwrap();
                }
                _ => stream
                    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap(),
            }
        }
    });
    url
}

#[test]
fn model_install_status_and_remove() {
    let i = Instance::new();
    // No instance yet: nothing to attach a model to.
    assert!(i.fails(&["model", "status"]).contains("No Memex data"));
    drop(memex_service::Service::open(&i.data()).unwrap());

    let status = i.ok(&["model", "status"]);
    assert!(status.contains("Semantic search: off"), "{status}");
    assert!(status.contains("potion-multilingual-128M") && status.contains("license MIT"), "{status}");
    assert!(status.contains("not installed") && status.contains("0 notes, 0 passages"), "{status}");
    assert!(i.ok(&["status"]).contains("Semantic search: off"));

    // Offline installation from a directory.
    let source = i.dir.path().join("tiny");
    let manifest = memex_embed::testing::write_tiny_model(&source, "tiny-cli");
    let from = source.to_string_lossy().into_owned();
    let out = i.ok(&["model", "install", "--from", &from]);
    assert!(out.contains("Model tiny-cli installed in"), "{out}");
    assert!(out.contains("License: CC0-1.0") && out.contains("Semantic search is on"), "{out}");
    let installed = i.data().join("models/tiny-cli");
    assert_eq!(memex_embed::Manifest::read(&installed).unwrap(), manifest);
    memex_embed::StaticModel::load(&installed).unwrap();
    let status = i.ok(&["model", "status"]);
    assert!(
        status.contains("Semantic search: on") && status.contains("Tiny test model (tiny-cli)"),
        "{status}"
    );
    assert!(status.contains(&format!("installed in {}", installed.display())), "{status}");
    assert!(i.ok(&["status"]).contains("Semantic search: on (model tiny-cli, 0 notes indexed)"));
    let french = i.ok(&["--lang", "fr", "model", "status"]);
    assert!(
        french.contains("Recherche sémantique : activée") && french.contains("licence CC0-1.0"),
        "{french}"
    );
    {
        let store = memex_store::Store::open(&i.data().join("memex.db")).unwrap();
        assert_eq!(store.get_setting("semantic_enabled").unwrap().as_deref(), Some("true"));
        assert_eq!(store.get_setting("semantic_model").unwrap().as_deref(), Some("tiny-cli"));
    }

    // From an archive, as published by the release workflow.
    let dist = i.dir.path().join("dist");
    std::fs::create_dir(&dist).unwrap();
    let archive = memex_embed::testing::pack_archive(&source, &dist);
    let out = i.ok(&["model", "install", "--from", &archive.to_string_lossy()]);
    assert!(out.contains("Model tiny-cli installed"), "{out}");

    // A tampered archive is rejected and the installed model is untouched.
    let mut weights = std::fs::read(source.join("model.safetensors")).unwrap();
    let last = weights.len() - 1;
    weights[last] ^= 1;
    std::fs::write(source.join("model.safetensors"), &weights).unwrap();
    let bad_dist = i.dir.path().join("bad-dist");
    std::fs::create_dir(&bad_dist).unwrap();
    let bad_archive = memex_embed::testing::pack_archive(&source, &bad_dist);
    let out = i.fails(&["model", "install", "--from", &bad_archive.to_string_lossy()]);
    assert!(out.contains("model.safetensors") && out.contains("SHA-256"), "{out}");
    // The same from the tampered directory, and from paths that are not models.
    assert!(i.fails(&["model", "install", "--from", &from]).contains("model.safetensors"));
    assert!(i.fails(&["model", "install", "--from", "/nonexistent/model"]).contains("does not exist"));
    assert!(!i.fails(&["model", "install", "--from", &i.config().to_string_lossy()]).is_empty());
    memex_embed::StaticModel::load(&installed).unwrap();
    let left: Vec<_> =
        std::fs::read_dir(i.data().join("models")).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(left, ["tiny-cli"], "no staging directory is left behind");

    // Removal asks for confirmation; vectors are kept unless --purge.
    {
        let store = memex_store::Store::open(&i.data().join("memex.db")).unwrap();
        let brain = memex_core::Brain {
            id: memex_core::new_id(),
            slug: "b".into(),
            name: "B".into(),
            created_by: "x".into(),
            created_at: 0,
            seq: 0,
        };
        store.create_brain(&brain).unwrap();
        let chunk = memex_store::NewEmbedding { start: 0, end: 1, vector: vec![0; 32] };
        store.replace_embeddings(&brain.id, "a.md", "h", "tiny-cli", &[chunk]).unwrap();
    }
    assert!(i.ok(&["status"]).contains("1 notes indexed"));
    assert!(i.fails(&["model", "remove"]).contains("--yes"));
    assert!(installed.exists());
    let out = i.ok(&["model", "remove", "--yes"]);
    assert!(out.contains("Model removed") && out.contains("were kept"), "{out}");
    assert!(!installed.exists());
    let status = i.ok(&["model", "status"]);
    assert!(status.contains("Semantic search: off") && status.contains("not installed"), "{status}");
    let out = i.ok(&["model", "remove", "-y", "--purge"]);
    assert!(out.contains("No model was installed") && out.contains("1 stored vectors were deleted"), "{out}");
}

#[test]
fn model_download_only_accepts_the_published_files() {
    let i = Instance::new();
    drop(memex_service::Service::open(&i.data()).unwrap());
    let models = i.data().join("models");

    // A server answering with a valid model archive, with a matching
    // checksum, under the published name, but not the published model:
    // the hashes compiled into the binary decide, not the download.
    let source = i.dir.path().join("tiny");
    memex_embed::testing::write_tiny_model(&source, "potion-multilingual-128M");
    let dist = i.dir.path().join("dist");
    std::fs::create_dir(&dist).unwrap();
    memex_embed::testing::pack_archive(&source, &dist);
    let url = serve_files(dist.clone(), 2);
    let out = memex_with_model_url(&i, &url, &["model", "install"]);
    let message = text(&out);
    assert!(!out.status.success(), "{message}");
    assert!(message.contains("Downloading") && message.contains("100 %"), "{message}");
    assert!(message.contains("could not be installed") && message.contains("not those of"), "{message}");

    // A damaged download: the checksum published next to the archive catches it.
    let archive = dist.join("memex-model-potion-multilingual-128M.tar.gz");
    let mut bytes = std::fs::read(&archive).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0xff;
    std::fs::write(&archive, bytes).unwrap();
    let url = serve_files(dist, 2);
    let message = text(&memex_with_model_url(&i, &url, &["model", "install"]));
    assert!(message.contains("could not be installed") && message.contains("SHA-256"), "{message}");

    // Nothing to download from: a clear failure, no partial state.
    let message = text(&memex_with_model_url(&i, "http://127.0.0.1:1/nowhere", &["model", "install"]));
    assert!(message.contains("could not be installed") && message.contains("cannot download"), "{message}");

    let left = std::fs::read_dir(&models).map(|d| d.count()).unwrap_or(0);
    assert_eq!(left, 0, "failed installations leave nothing in the models directory");
    let status = i.ok(&["model", "status"]);
    assert!(status.contains("Semantic search: off") && status.contains("not installed"), "{status}");
}

/// Maintenance commands open the database of a running server. Closing it
/// again must not take the write-ahead log away from under the server:
/// what the server writes afterwards has to stay visible and durable.
#[test]
fn commands_do_not_disturb_the_database_of_a_running_server() {
    let i = Instance::new();
    // The "server": a service kept open in this process.
    let service = memex_service::Service::open(&i.data()).unwrap();
    service.store.set_setting("probe", "before").unwrap();
    let wal = i.data().join("memex.db-wal");
    assert!(wal.exists(), "the server runs in WAL mode");

    for command in [&["status"][..], &["model", "status"], &["backup"]] {
        i.ok(command);
        assert!(
            wal.exists(),
            "`memex {}` removed the write-ahead log of the running server",
            command.join(" ")
        );
    }

    // Written by the server after the commands ran, read by a new process.
    service.store.set_setting("semantic_enabled", "true").unwrap();
    assert!(i.ok(&["model", "status"]).contains("Semantic search: on"));
    // And still there after the server stops and starts again.
    drop(service);
    let service = memex_service::Service::open(&i.data()).unwrap();
    assert_eq!(service.store.get_setting("semantic_enabled").unwrap().as_deref(), Some("true"));
    assert_eq!(service.store.get_setting("probe").unwrap().as_deref(), Some("before"));
}

#[test]
fn config_show_get_and_set() {
    let i = Instance::new();
    drop(memex_service::Service::open(&i.data()).unwrap());

    let shown = i.ok(&["config", "show"]);
    for expected in
        ["public_url", "https://brain.example.com", "update_mode", "notify", "listen", "tunnel.token"]
    {
        assert!(shown.contains(expected), "missing `{expected}` in:\n{shown}");
    }
    assert_eq!(i.ok(&["config", "get", "public_url"]).trim(), "https://brain.example.com");
    assert_eq!(i.ok(&["config", "get", "listen"]).trim(), "127.0.0.1:8787");
    assert!(i.fails(&["config", "get", "nope"]).contains("public_url"), "unknown keys list the known ones");

    // A file setting: validated, written, and the restart is explained
    // (no service runs here).
    let out = i.ok(&["config", "set", "public_url", "https://notes.example.org/"]);
    assert!(out.contains("public_url = https://notes.example.org"), "{out}");
    assert!(out.contains("next time it starts"), "{out}");
    assert_eq!(i.ok(&["config", "get", "public_url"]).trim(), "https://notes.example.org");
    let file = std::fs::read_to_string(i.config()).unwrap();
    assert!(
        file.contains("public_url = \"https://notes.example.org\"") && file.contains("data_dir"),
        "{file}"
    );
    assert!(i.fails(&["config", "set", "public_url", "notes.example.org"]).contains("https://"));
    assert_eq!(i.ok(&["config", "get", "public_url"]).trim(), "https://notes.example.org");

    // Database settings apply at once and are those the web app edits.
    let out = i.ok(&["config", "set", "update_mode", "auto"]);
    assert!(out.contains("update_mode = auto") && out.contains("immediately"), "{out}");
    assert!(i.ok(&["status"]).contains("Updates: auto"));
    assert!(i.fails(&["config", "set", "update_mode", "weekly"]).contains("auto, notify, manual"));
    i.ok(&["config", "set", "instance_name", "Team brain"]);
    assert_eq!(i.ok(&["config", "get", "instance_name"]).trim(), "Team brain");
    assert!(i.ok(&["--lang", "fr", "config", "set", "allow_member_brains", "oui"]).contains("true"));

    // What `memex install` decides is read-only here.
    assert!(i.fails(&["config", "set", "listen", "0.0.0.0:80"]).contains("memex install"));
}

/// Answers every request like a mail provider would, with `status` and
/// `body`, and hands back what it received.
fn provider_stub(status: &'static str, body: &'static str) -> (String, std::sync::mpsc::Receiver<String>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut head, mut length) = (String::new(), 0usize);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) <= 2 {
                    break;
                }
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap_or(0);
                }
                head.push_str(&line);
            }
            let mut content = vec![0u8; length];
            let _ = reader.read_exact(&mut content);
            let mut stream = stream;
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = tx.send(format!("{head}\n{}", String::from_utf8_lossy(&content)));
        }
    });
    (url, rx)
}

#[test]
fn notify_channels_from_the_command_line() {
    let i = Instance::new();
    // The provider stand-ins of this test are on this machine.
    let mut config = std::fs::read_to_string(i.config()).unwrap();
    config.push_str("notify_allow_private = true\n");
    std::fs::write(i.config(), config).unwrap();
    drop(memex_service::Service::open(&i.data()).unwrap());
    add_admin(&i.data(), "ada@example.test");
    assert!(i.ok(&["notify", "list"]).contains("No notification channel yet"));
    let providers = i.ok(&["notify", "providers"]);
    assert!(providers.contains("resend") && providers.contains("MEMEX_NOTIFY_API_KEY"), "{providers}");

    // Without a terminal everything must be on the command line.
    assert!(i.fails(&["notify", "set", "Mail"]).contains("--kind"));
    let missing =
        i.fails(&["notify", "set", "Mail", "--kind", "resend", "--field", "from=memex@example.org"]);
    assert!(missing.contains("api_key") && missing.contains("--field"), "{missing}");
    assert!(i.fails(&["notify", "set", "Mail", "--kind", "pigeon"]).contains("resend"));

    // The key comes from the environment, so it is not in the process list.
    let (url, received) = provider_stub("200 OK", r#"{"id":"1"}"#);
    let base = format!("api_base={url}");
    let out = Command::new(env!("CARGO_BIN_EXE_memex"))
        .args([
            "notify",
            "set",
            "Mail",
            "--kind",
            "resend",
            "-f",
            "from=Memex <memex@example.org>",
            "-f",
            &base,
        ])
        .env_clear()
        .env("MEMEX_CONFIG", i.config())
        .env("MEMEX_NOTIFY_API_KEY", "re_cli_secret")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let created = text(&out);
    assert!(out.status.success(), "{created}");
    assert!(created.contains("Channel \"Mail\" saved") && created.contains("********"), "{created}");
    assert!(!created.contains("re_cli_secret"), "the key must never be printed:\n{created}");
    let listed = i.ok(&["notify", "list"]);
    assert!(listed.contains("Mail - E-mail (Resend) - on") && !listed.contains("re_cli_secret"), "{listed}");

    // The test goes to the first administrator unless told otherwise, with
    // the stored key, and the provider's verdict is reported.
    let out = i.ok(&["notify", "test", "mail"]);
    assert!(out.contains("ada@example.test") && out.contains("accepted"), "{out}");
    let request = received.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    assert!(request.starts_with("POST /emails "), "{request}");
    assert!(request.to_lowercase().contains("authorization: bearer re_cli_secret"), "{request}");
    assert!(request.contains("ada@example.test"), "{request}");
    i.ok(&["notify", "test", "Mail", "--to", "bob@example.test"]);
    assert!(received.recv_timeout(std::time::Duration::from_secs(10)).unwrap().contains("bob@example.test"));
    assert!(i.fails(&["notify", "test", "Mail", "--to", "nobody"]).contains("not an e-mail address"));

    // A refusal by the provider is shown as answered, and fails the command.
    let (refusing, _requests) = provider_stub("403 Forbidden", r#"{"message":"API key is invalid"}"#);
    // Another destination keeps the key only if it is given again.
    let moved = format!("api_base={refusing}");
    let kept = i.fails(&["notify", "set", "Mail", "--field", &moved, "--name", "Team mail"]);
    assert!(kept.contains("api_key") && !kept.contains("re_cli_secret"), "{kept}");
    let out = i.ok(&[
        "notify",
        "set",
        "Mail",
        "--field",
        &moved,
        "--field",
        "api_key=re_cli_secret",
        "--name",
        "Team mail",
    ]);
    assert!(out.contains("Team mail"), "{out}");
    let refused = i.fails(&["notify", "test", "Team mail"]);
    assert!(refused.contains("403") && refused.contains("API key is invalid"), "{refused}");
    assert!(!refused.contains("re_cli_secret"), "{refused}");

    // The channel is what the web app reads: same table, key kept.
    let store = memex_store::Store::open(&i.data().join("memex.db")).unwrap();
    let channels = store.list_notify_channels().unwrap();
    assert_eq!(channels.len(), 1);
    assert_eq!(channels[0].config["api_key"], "re_cli_secret");
    assert_eq!(channels[0].config["from"], "Memex <memex@example.org>");
    drop(store);

    assert!(i.ok(&["notify", "set", "Team mail", "--disable"]).contains("off"));
    assert!(i.fails(&["notify", "remove", "Team mail"]).contains("--yes"));
    assert!(i.ok(&["notify", "remove", "Team mail", "--yes"]).contains("removed"));
    assert!(i.fails(&["notify", "test", "Team mail"]).contains("Team mail"));
    assert!(i.ok(&["notify", "list"]).contains("No notification channel yet"));
}

/// Every entry of `dir` (itself included) that the group or others can
/// read, write or enter.
#[cfg(unix)]
fn open_to_others(dir: &Path) -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(path) = pending.pop() {
        let meta = std::fs::symlink_metadata(&path).unwrap();
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.permissions().mode() & 0o077 != 0 {
            found.push(format!("{} {:o}", path.display(), meta.permissions().mode() & 0o777));
        }
        if meta.is_dir() {
            pending.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
        }
    }
    found
}

/// Started by hand, under an ordinary umask and on a data directory that an
/// earlier version left readable by everyone, the commands and the server
/// leave nothing in it that another account of the machine can read: not
/// the notes, not the database, not what the index and the history write
/// through their own libraries.
#[cfg(unix)]
#[test]
fn the_data_directory_is_closed_to_other_accounts_whatever_the_umask() {
    use std::os::unix::fs::PermissionsExt;
    let i = Instance::new();
    // An installation of an earlier version: 0755 folders, 0644 files.
    {
        let service = memex_service::Service::open(&i.data()).unwrap();
        add_admin(&i.data(), "ada@example.test");
        let user = service.store.list_users().unwrap().remove(0);
        let admin = memex_core::Principal {
            user_id: user.id,
            user_name: user.name,
            role: memex_core::Role::Admin,
            via: memex_core::Via::Web,
            client: None,
            restrictions: None,
            authorization: None,
            can_write: true,
            keys: None,
        };
        let brain = service.create_brain(&admin, "Agence").unwrap();
        let mode = memex_service::WriteMode::Overwrite;
        service.write(&admin, &brain.id, "Clients/brief.md", b"zanzibar".to_vec(), mode).unwrap();
    }
    let mut pending = vec![i.data()];
    while let Some(path) = pending.pop() {
        let meta = std::fs::metadata(&path).unwrap();
        let open = if meta.is_dir() { 0o055 } else { 0o044 };
        let mode = meta.permissions().mode() & 0o777 | open;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        if meta.is_dir() {
            pending.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
        }
    }
    assert!(open_to_others(&i.data()).len() > 10);

    // A maintenance command: closes what was open, and what it writes (a
    // whole new search index) is closed from the start.
    i.ok(&["reindex"]);
    assert_eq!(open_to_others(&i.data()), Vec::<String>::new());
    i.ok(&["backup"]);
    assert_eq!(open_to_others(&i.data()), Vec::<String>::new());

    // The server itself, started by hand on a fresh directory.
    let fresh = Instance::new();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut config = std::fs::read_to_string(fresh.config()).unwrap();
    config.push_str(&format!("listen = \"127.0.0.1:{port}\"\nupdate_mode = \"manual\"\n"));
    std::fs::write(fresh.config(), config).unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_memex"))
        .arg("serve")
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("MEMEX_CONFIG", fresh.config())
        .env("MEMEX_UPDATE_URL", "http://127.0.0.1:1/feed")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut listening = false;
    for _ in 0..200 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            listening = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let open = open_to_others(&fresh.data());
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(listening, "the server did not start");
    assert!(fresh.data().join("memex.db").exists());
    assert_eq!(open, Vec::<String>::new());
}
