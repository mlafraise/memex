use super::apply::{self, AssumeYes, Interact};
use super::detect::{self, ApacheFlavor, Detected, NginxLayout};
use super::manifest::Manifest;
use super::plan::{self, Answers, HttpsChoice, Mode, Plan, ProxyChoice};
use super::{proxy, reset, systemd, uninstall};
use crate::config::{Config, TlsMode, TunnelMode};
use crate::system::fake::FakeSystem;
use crate::system::System;
use crate::ui::Ui;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const EN: Ui = Ui { lang: "en" };

/// A bare Debian server, as root, installed through `install.sh`.
fn machine() -> Detected {
    Detected {
        is_root: true,
        arch: "x86_64".into(),
        systemd: true,
        nginx: None,
        apache: None,
        certbot: false,
        listeners: BTreeMap::new(),
        cloudflared: None,
        current_exe: PathBuf::from("/usr/local/bin/memex"),
        user_exists: false,
        service_active: false,
        primary_ip: Some("203.0.113.7".into()),
        ipv6: true,
    }
}

fn answers(mode: Mode) -> Answers {
    Answers { mode, ..Answers::default() }
}

fn build(answers: &Answers, det: &Detected) -> Plan {
    plan::build(answers, det).unwrap()
}

fn error(answers: &Answers, det: &Detected) -> String {
    plan::build(answers, det).unwrap_err().0.key.to_string()
}

fn note_keys(plan: &Plan) -> Vec<&'static str> {
    plan.notes.iter().map(|n| n.key).collect()
}

/// Steps every root + systemd installation starts and ends with.
const PREFIX: [&str; 5] = [
    "create system user memex",
    "mkdir /var/lib/memex 0700 memex:memex",
    "mkdir /var/lib/memex/bin 0755 memex:memex",
    "install /usr/local/bin/memex -> /var/lib/memex/bin/memex",
    "link /usr/local/bin/memex -> /var/lib/memex/bin/memex",
];
const SUFFIX: [&str; 7] = [
    "mkdir /etc/memex 0755",
    "write config",
    "init data",
    "write /etc/systemd/system/memex.service 0644",
    "run systemctl daemon-reload",
    "run systemctl enable --now memex.service",
    "wait healthy",
];

fn framed(middle: &[&str]) -> Vec<String> {
    PREFIX.iter().chain(middle).chain(SUFFIX.iter()).map(|s| s.to_string()).collect()
}

/// Same, behind a web server whose configuration is checked first.
fn framed_behind(precheck: &str, middle: &[&str]) -> Vec<String> {
    std::iter::once(precheck.to_string()).chain(framed(middle)).collect()
}

#[test]
fn plan_ip_mode() {
    let plan = build(&answers(Mode::Ip), &machine());
    assert_eq!(plan.lines(), framed(&[]));
    assert_eq!(plan.config.listen.to_string(), "0.0.0.0:8787");
    assert_eq!(plan.config.public_url, "http://203.0.113.7:8787");
    assert!(!plan.config.trusted_proxy);
    assert_eq!((plan.config.tls.mode, plan.config.tunnel.mode), (TlsMode::Off, TunnelMode::Off));
    assert_eq!(plan.health_url, "http://127.0.0.1:8787/health");
    assert_eq!(note_keys(&plan), ["cli-note-plain-http"]);
    assert_eq!(plan.owner.as_deref(), Some("memex:memex"));
    let unit = plan.file(systemd::UNIT_PATH).unwrap();
    assert!(unit.contains("ExecStart=/var/lib/memex/bin/memex serve --config /etc/memex/config.toml"));
    assert!(unit.contains("CapabilityBoundingSet=\n") && !unit.contains("AmbientCapabilities"));
    assert_eq!(
        plan.manifest,
        Manifest {
            version: crate::VERSION.into(),
            mode: "ip".into(),
            data_dir: "/var/lib/memex".into(),
            config_path: "/etc/memex/config.toml".into(),
            binary: Some("/var/lib/memex/bin/memex".into()),
            link: Some("/usr/local/bin/memex".into()),
            unit: Some(systemd::UNIT_PATH.into()),
            created_user: true,
            ..Manifest::default()
        }
    );

    // Port 80, an explicit public URL, and a reinstall over a running service.
    let mut a = answers(Mode::Ip);
    a.port = 80;
    let mut det = machine();
    det.user_exists = true;
    det.service_active = true;
    det.current_exe = "/var/lib/memex/bin/memex".into();
    let plan = build(&a, &det);
    assert_eq!(plan.config.public_url, "http://203.0.113.7");
    assert!(plan.file(systemd::UNIT_PATH).unwrap().contains("AmbientCapabilities=CAP_NET_BIND_SERVICE"));
    let lines = plan.lines();
    assert!(!lines.contains(&"create system user memex".to_string()));
    assert!(!lines.iter().any(|l| l.starts_with("install ")), "already in place: {lines:?}");
    assert!(lines.contains(&"run systemctl restart memex.service".to_string()));
    assert!(!plan.manifest.created_user);
    a.public_url = Some("http://198.51.100.9:80/".into());
    assert_eq!(build(&a, &det).config.public_url, "http://198.51.100.9:80");
}

#[test]
fn plan_domain_with_nginx_and_certbot() {
    let mut det = machine();
    det.nginx = Some(NginxLayout::Sites);
    det.certbot = true;
    det.listeners.insert(80, "nginx".into());
    let mut a = answers(Mode::Domain);
    a.domain = "Brain.Example.com".into();
    a.email = "ops@example.com".into();
    let plan = build(&a, &det);
    assert_eq!(
        plan.lines(),
        framed_behind("precheck nginx -t", &[
            "write /etc/nginx/sites-available/memex.conf 0644",
            "link /etc/nginx/sites-enabled/memex.conf -> /etc/nginx/sites-available/memex.conf",
            "run(validate) nginx -t",
            "run systemctl reload-or-restart nginx",
            "run(https) certbot --nginx -d brain.example.com --non-interactive --agree-tos --redirect -m ops@example.com",
        ])
    );
    assert_eq!(plan.config.listen.to_string(), "127.0.0.1:8787");
    assert!(plan.config.trusted_proxy);
    assert_eq!(plan.config.public_url, "https://brain.example.com");
    assert_eq!(plan.config.tls.mode, TlsMode::Off, "TLS is terminated by nginx");
    assert!(plan.notes.is_empty());
    assert_eq!(plan.manifest.proxy.as_deref(), Some("nginx"));
    assert_eq!(
        plan.manifest.proxy_files,
        [
            PathBuf::from("/etc/nginx/sites-available/memex.conf"),
            "/etc/nginx/sites-enabled/memex.conf".into()
        ]
    );
    assert_eq!(
        plan.file("/etc/nginx/sites-available/memex.conf").unwrap(),
        proxy::nginx_site("brain.example.com", 8787, true)
    );

    // Without certbot: HTTP only, with instructions. conf.d layout, no e-mail.
    det.certbot = false;
    det.nginx = Some(NginxLayout::ConfD);
    let plan = build(&a, &det);
    assert_eq!(
        plan.lines(),
        framed_behind(
            "precheck nginx -t",
            &[
                "write /etc/nginx/conf.d/memex.conf 0644",
                "run(validate) nginx -t",
                "run systemctl reload-or-restart nginx"
            ]
        )
    );
    assert_eq!(plan.config.public_url, "http://brain.example.com");
    assert_eq!(note_keys(&plan), ["cli-note-https-manual"]);
    assert!(plan.notes[0].render(EN).contains("certbot --nginx -d brain.example.com"));

    // HTTPS declined; certbot without an e-mail address.
    det.certbot = true;
    a.https = HttpsChoice::Off;
    let plan = build(&a, &det);
    assert!(!plan.lines().iter().any(|l| l.contains("certbot")));
    assert_eq!(plan.config.public_url, "http://brain.example.com");
    a.https = HttpsChoice::On;
    a.email.clear();
    let lines = build(&a, &det).lines();
    assert!(lines.iter().any(|l| l.ends_with("--redirect --register-unsafely-without-email")), "{lines:?}");
}

#[test]
fn plan_domain_with_apache() {
    let mut det = machine();
    det.apache = Some(ApacheFlavor::Debian);
    det.certbot = true;
    det.listeners.insert(443, "apache2".into());
    // nginx is installed too but Apache holds the ports: Apache wins.
    det.nginx = Some(NginxLayout::Sites);
    let mut a = answers(Mode::Domain);
    a.domain = "brain.example.com".into();
    a.port = 9000;
    let plan = build(&a, &det);
    assert_eq!(
        plan.lines(),
        framed_behind("precheck apache2ctl configtest", &[
            "write /etc/apache2/sites-available/memex.conf 0644",
            "run a2enmod proxy proxy_http proxy_wstunnel headers rewrite",
            "run a2ensite memex",
            "run(validate) apache2ctl configtest",
            "run systemctl reload-or-restart apache2",
            "run(https) certbot --apache -d brain.example.com --non-interactive --agree-tos --redirect --register-unsafely-without-email",
        ])
    );
    assert_eq!(plan.config.listen.to_string(), "127.0.0.1:9000");
    assert!(plan.config.trusted_proxy);
    assert_eq!(plan.config.public_url, "https://brain.example.com");
    assert_eq!(plan.manifest.proxy.as_deref(), Some("apache2"));
    assert_eq!(
        plan.file("/etc/apache2/sites-available/memex.conf").unwrap(),
        proxy::apache_vhost("brain.example.com", 9000)
    );

    // Fedora/RHEL flavor, forced with --proxy apache, without certbot.
    det.apache = Some(ApacheFlavor::Rhel);
    det.listeners.clear();
    det.certbot = false;
    a.proxy = ProxyChoice::Apache;
    let plan = build(&a, &det);
    assert_eq!(
        plan.lines(),
        framed_behind(
            "precheck apachectl configtest",
            &[
                "write /etc/httpd/conf.d/memex.conf 0644",
                "run(validate) apachectl configtest",
                "run systemctl reload-or-restart httpd",
            ]
        )
    );
    assert_eq!(note_keys(&plan), ["cli-note-selinux", "cli-note-https-manual"]);
    assert_eq!(plan.manifest.proxy.as_deref(), Some("httpd"));
}

#[test]
fn plan_domain_served_directly_with_acme() {
    let mut a = answers(Mode::Domain);
    a.domain = "brain.example.com".into();
    a.email = "ops@example.com".into();
    let plan = build(&a, &machine());
    assert_eq!(plan.lines(), framed(&[]));
    let expected = Config {
        listen: "0.0.0.0:443".parse().unwrap(),
        public_url: "https://brain.example.com".into(),
        trusted_proxy: false,
        tls: crate::config::TlsConfig {
            mode: TlsMode::Acme,
            domain: "brain.example.com".into(),
            email: "ops@example.com".into(),
            staging: false,
        },
        ..Config::default()
    };
    assert_eq!(plan.config, expected);
    assert_eq!(plan.health_url, "https://brain.example.com/health");
    assert_eq!(note_keys(&plan), ["cli-note-acme"]);
    assert!(plan.file(systemd::UNIT_PATH).unwrap().contains("AmbientCapabilities=CAP_NET_BIND_SERVICE"));

    // HTTPS declined: plain HTTP on port 80.
    a.https = HttpsChoice::Off;
    let plan = build(&a, &machine());
    assert_eq!(plan.config.listen.to_string(), "0.0.0.0:80");
    assert_eq!(
        (plan.config.tls.mode, plan.config.public_url.as_str()),
        (TlsMode::Off, "http://brain.example.com")
    );
    assert_eq!(plan.health_url, "http://127.0.0.1:80/health");

    // A previous direct installation of Memex on the ports is not an obstacle.
    let mut det = machine();
    det.listeners.insert(443, "memex".into());
    a.https = HttpsChoice::Auto;
    assert_eq!(build(&a, &det).config.tls.mode, TlsMode::Acme);

    // Another program holds the ports: stay behind it and say what to do.
    det.listeners.insert(80, "caddy".into());
    let plan = build(&a, &det);
    assert_eq!(plan.config.listen.to_string(), "127.0.0.1:8787");
    assert!(plan.config.trusted_proxy);
    assert_eq!(plan.config.public_url, "https://brain.example.com");
    assert_eq!(note_keys(&plan), ["cli-note-other-proxy"]);
    assert!(
        plan.notes[0].render(EN).contains("caddy")
            && plan.notes[0].render(EN).contains("http://127.0.0.1:8787")
    );
    assert_eq!(plan.lines(), framed(&[]));
    // …unless told to serve directly, which cannot work.
    a.proxy = ProxyChoice::None;
    assert_eq!(error(&a, &det), "cli-error-ports-busy");
}

#[test]
fn plan_quick_tunnel() {
    let plan = build(&answers(Mode::TunnelQuick), &machine());
    assert_eq!(
        plan.lines(),
        framed(&["download https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-amd64 -> /usr/local/bin/cloudflared"])
    );
    assert_eq!(plan.config.listen.to_string(), "127.0.0.1:8787");
    assert!(plan.config.trusted_proxy && plan.quick_tunnel);
    assert_eq!(plan.config.public_url, "");
    assert_eq!(plan.config.tunnel.mode, TunnelMode::Quick);
    assert_eq!(plan.config.tunnel.cloudflared, PathBuf::from("/usr/local/bin/cloudflared"));
    assert_eq!(plan.config.tunnel.token, "");
    assert_eq!(note_keys(&plan), ["cli-note-quick-tunnel"]);
    assert_eq!(plan.manifest.cloudflared, Some("/usr/local/bin/cloudflared".into()));

    // cloudflared already installed: used as is, never downloaded or removed.
    let mut det = machine();
    det.cloudflared = Some("/usr/bin/cloudflared".into());
    det.arch = "aarch64".into();
    let plan = build(&answers(Mode::TunnelQuick), &det);
    assert_eq!(plan.lines(), framed(&[]));
    assert_eq!(plan.config.tunnel.cloudflared, PathBuf::from("/usr/bin/cloudflared"));
    assert_eq!(plan.manifest.cloudflared, None);

    det.cloudflared = None;
    let lines = build(&answers(Mode::TunnelQuick), &det).lines();
    assert!(lines.iter().any(|l| l.contains("/cloudflared-linux-arm64 ->")), "{lines:?}");
    det.arch = "riscv64".into();
    assert_eq!(error(&answers(Mode::TunnelQuick), &det), "cli-error-arch-unsupported");
}

#[test]
fn plan_named_tunnel() {
    let mut a = answers(Mode::TunnelNamed);
    a.tunnel_token = " eyJhIjoiMTIzIn0= ".into();
    a.domain = "https://brain.example.com/".into();
    let plan = build(&a, &machine());
    assert_eq!(
        plan.lines(),
        framed(&["download https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-amd64 -> /usr/local/bin/cloudflared"])
    );
    assert_eq!(plan.config.tunnel.mode, TunnelMode::Named);
    assert_eq!(plan.config.tunnel.token, "eyJhIjoiMTIzIn0=");
    assert_eq!(plan.config.public_url, "https://brain.example.com");
    assert_eq!(plan.config.listen.to_string(), "127.0.0.1:8787");
    assert!(plan.config.trusted_proxy && !plan.quick_tunnel);
    assert_eq!(note_keys(&plan), ["cli-note-named-tunnel"]);
    assert!(plan.notes[0].render(EN).contains("http://localhost:8787"));
    // The token is in the configuration only: never in a command line or a file of the plan.
    assert!(!format!("{:?}", plan.steps).contains("eyJhIjoi"));

    a.tunnel_token.clear();
    assert_eq!(error(&a, &machine()), "cli-error-token-missing");
    a.tunnel_token = "tok".into();
    a.domain.clear();
    assert_eq!(error(&a, &machine()), "cli-error-domain-invalid");
}

#[test]
fn plan_without_root_or_systemd() {
    // Not root: only possible with --no-systemd, on a high port, with the binary where it is.
    let mut det = machine();
    det.is_root = false;
    det.current_exe = "/home/ada/bin/memex".into();
    let mut a = answers(Mode::TunnelQuick);
    assert_eq!(error(&a, &det), "cli-error-need-root");
    a.systemd = false;
    a.data_dir = "/home/ada/memex".into();
    a.config_path = "/home/ada/memex/config.toml".into();
    let plan = build(&a, &det);
    assert_eq!(
        plan.lines(),
        [
            "mkdir /home/ada/memex 0700",
            "mkdir /home/ada/memex/bin 0755",
            "download https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-amd64 -> /home/ada/memex/bin/cloudflared",
            "mkdir /home/ada/memex 0755",
            "write config",
            "init data",
        ]
    );
    assert!(!plan.service && plan.owner.is_none());
    assert_eq!(plan.serve_command, "/home/ada/bin/memex serve --config /home/ada/memex/config.toml");
    assert_eq!(plan.manifest.binary, None);
    a.mode = Mode::Ip;
    a.port = 80;
    assert_eq!(error(&a, &det), "cli-error-port-needs-root");
    a.mode = Mode::Domain;
    a.domain = "brain.example.com".into();
    a.port = 8787;
    assert_eq!(error(&a, &det), "cli-error-port-needs-root", "direct HTTPS needs port 443");

    // Root in a container without systemd: no user, no unit, a note.
    let mut det = machine();
    det.systemd = false;
    let plan = build(&answers(Mode::Ip), &det);
    assert_eq!(
        plan.lines(),
        [
            "mkdir /var/lib/memex 0700",
            "mkdir /var/lib/memex/bin 0755",
            "install /usr/local/bin/memex -> /var/lib/memex/bin/memex",
            "link /usr/local/bin/memex -> /var/lib/memex/bin/memex",
            "mkdir /etc/memex 0755",
            "write config",
            "init data",
        ]
    );
    assert_eq!(note_keys(&plan), ["cli-note-plain-http", "cli-note-no-systemd"]);

    // --no-start enables the service without starting it.
    let mut a = answers(Mode::Ip);
    a.start = false;
    let lines = build(&a, &machine()).lines();
    assert_eq!(lines.last().unwrap(), "run systemctl enable memex.service");
    assert!(!lines.contains(&"wait healthy".to_string()));
}

#[test]
fn plan_rejects_bad_input() {
    let mut a = answers(Mode::Domain);
    for bad in [
        "",
        "localhost",
        "exa mple.com",
        "example.com; rm -rf /",
        "-bad.example.com",
        "a..b",
        "ex\nample.com",
        "ex{ample}.com",
    ] {
        a.domain = bad.into();
        assert_eq!(error(&a, &machine()), "cli-error-domain-invalid", "{bad:?}");
    }
    a.domain = "brain.example.com".into();
    a.proxy = ProxyChoice::Nginx;
    assert_eq!(error(&a, &machine()), "cli-error-proxy-missing");
    a.proxy = ProxyChoice::Apache;
    assert_eq!(error(&a, &machine()), "cli-error-proxy-missing");
    a.proxy = ProxyChoice::Auto;
    a.port = 0;
    assert_eq!(error(&a, &machine()), "cli-error-port-invalid");
    // Errors are translated.
    let err = plan::build(&answers(Mode::TunnelNamed), &machine()).unwrap_err();
    assert!(err.to_string().contains("token"), "{err}");
    assert_ne!(err.0.render(Ui { lang: "fr" }), err.to_string());
    assert_eq!(proxy::normalize_domain(" HTTPS://Brain.Example.COM/ "), Some("brain.example.com".into()));
}

#[test]
fn nginx_site_snapshot() {
    let expected = r#"# Managed by Memex (`memex install`). Memex asks before overwriting this file
# and keeps a copy of the previous one as memex.conf.memex.bak.

map $http_upgrade $memex_connection_upgrade {
    default upgrade;
    ''      close;
}

server {
    listen 80;
    listen [::]:80;
    server_name brain.example.com;

    client_max_body_size 64m;

    location / {
        proxy_pass http://127.0.0.1:8787;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header X-Forwarded-Host $host;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $memex_connection_upgrade;
        proxy_read_timeout 3600s;
        proxy_send_timeout 3600s;
    }

    # Streaming endpoint: answer chunks must reach the client immediately.
    location /mcp {
        proxy_pass http://127.0.0.1:8787;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header X-Forwarded-Host $host;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $memex_connection_upgrade;
        proxy_read_timeout 3600s;
        proxy_send_timeout 3600s;
        proxy_buffering off;
        proxy_cache off;
    }

    # Streaming endpoint: answer chunks must reach the client immediately.
    location /api/v1/events {
        proxy_pass http://127.0.0.1:8787;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header X-Forwarded-Host $host;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $memex_connection_upgrade;
        proxy_read_timeout 3600s;
        proxy_send_timeout 3600s;
        proxy_buffering off;
        proxy_cache off;
    }
}
"#;
    assert_eq!(proxy::nginx_site("brain.example.com", 8787, true), expected);
    // Hosts without IPv6: nginx refuses `listen [::]:80`, so the line is left out.
    let v4_only = proxy::nginx_site("brain.example.com", 8787, false);
    assert_eq!(v4_only, expected.replace("    listen [::]:80;\n", ""));
    assert!(
        v4_only.contains("    listen 80;\n    server_name brain.example.com;") && !v4_only.contains("[::]")
    );
}

#[test]
fn apache_vhost_snapshot() {
    let expected = r#"# Managed by Memex (`memex install`). Memex asks before overwriting this file
# and keeps a copy of the previous one as memex.conf.memex.bak.

<VirtualHost *:80>
    ServerName brain.example.com

    ProxyRequests Off
    ProxyPreserveHost On
    # 64 MB, like the limit of the Memex server itself.
    LimitRequestBody 67108864

    RequestHeader set X-Forwarded-Proto expr=%{REQUEST_SCHEME}
    RequestHeader set X-Forwarded-Host expr=%{HTTP_HOST}

    # WebSocket connections.
    RewriteEngine On
    RewriteCond %{HTTP:Upgrade} =websocket [NC]
    RewriteRule ^/(.*)$ ws://127.0.0.1:9000/$1 [P,L]

    # Streaming endpoints (MCP, server-sent events): flush immediately.
    ProxyPass /mcp http://127.0.0.1:9000/mcp flushpackets=on timeout=3600
    ProxyPass /api/v1/events http://127.0.0.1:9000/api/v1/events flushpackets=on timeout=3600

    ProxyPass / http://127.0.0.1:9000/ timeout=3600
    ProxyPassReverse / http://127.0.0.1:9000/
</VirtualHost>
"#;
    assert_eq!(proxy::apache_vhost("brain.example.com", 9000), expected);
}

#[test]
fn systemd_unit_snapshot() {
    let spec = systemd::UnitSpec {
        binary: "/var/lib/memex/bin/memex".into(),
        config_path: "/etc/memex/config.toml".into(),
        data_dir: "/var/lib/memex".into(),
        user: "memex".into(),
        privileged_port: true,
    };
    let expected = r#"# Managed by Memex (`memex install`). Local changes belong in a drop-in:
#   systemctl edit memex.service
[Unit]
Description=Memex - shared brain for humans and their AIs
Documentation=https://github.com/mlafraise/memex
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=0

[Service]
Type=simple
User=memex
Group=memex
ExecStart=/var/lib/memex/bin/memex serve --config /etc/memex/config.toml
WorkingDirectory=/var/lib/memex
# Memex exits on purpose after a self-update: always start it again.
Restart=always
RestartSec=2
LimitNOFILE=65536
UMask=0077

# Hardening. The data directory is the only writable location; it also holds
# the binary (/var/lib/memex/bin) so that self-updates work.
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=/var/lib/memex
ProtectHome=true
PrivateTmp=true
PrivateDevices=true
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectControlGroups=true
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK
RestrictSUIDSGID=true
RestrictRealtime=true
LockPersonality=true

[Install]
WantedBy=multi-user.target
"#;
    assert_eq!(systemd::unit(&spec), expected);

    // Data under /home: ProtectHome would hide it.
    let home = systemd::UnitSpec { data_dir: "/home/ada/memex".into(), privileged_port: false, ..spec };
    let unit = systemd::unit(&home);
    assert!(!unit.contains("ProtectHome") && unit.contains("ReadWritePaths=/home/ada/memex"));
    assert!(unit.contains("CapabilityBoundingSet=\nNoNewPrivileges=true"));
}

#[test]
fn detection() {
    let ss = r#"LISTEN 0      4096   127.0.0.53%lo:53         0.0.0.0:*    users:(("systemd-resolve",pid=612,fd=15))
LISTEN 0      511          0.0.0.0:80         0.0.0.0:*    users:(("nginx",pid=1432,fd=6),("nginx",pid=1431,fd=6))
LISTEN 0      128          0.0.0.0:22         0.0.0.0:*    users:(("sshd",pid=801,fd=3))
LISTEN 0      511             [::]:80            [::]:*    users:(("nginx",pid=1432,fd=7))
LISTEN 0      4096               *:443              *:*
LISTEN 0      4096       127.0.0.1:8080       0.0.0.0:*    users:(("java",pid=9,fd=3))
"#;
    let listeners = detect::parse_listeners(ss, &[80, 443]);
    assert_eq!(listeners, BTreeMap::from([(80, "nginx".to_string()), (443, String::new())]));
    assert!(detect::parse_listeners("", &[80]).is_empty());

    let sys = FakeSystem::new(true).with_programs(&["ss", "systemctl", "nginx", "certbot", "apache2ctl"]);
    sys.put_dir("/run/systemd/system");
    sys.put_dir("/etc/nginx/sites-available");
    sys.respond("ss -ltnpH", 0, ss);
    sys.respond("id -u memex", 1, "");
    sys.respond("systemctl is-active", 3, "");
    let det = detect::detect(&sys);
    assert!(det.is_root && det.systemd && det.certbot);
    assert_eq!(det.nginx, Some(NginxLayout::Sites));
    assert_eq!(det.apache, Some(ApacheFlavor::Debian));
    assert_eq!(det.listeners.get(&80).map(String::as_str), Some("nginx"));
    assert!(!det.user_exists && !det.service_active && det.cloudflared.is_none());
    assert!(!det.ipv6, "no /proc/net/if_inet6");
    sys.put_file("/proc/net/if_inet6", "00000000000000000000000000000001 01 80 10 80       lo\n");
    assert!(detect::detect(&sys).ipv6);
    sys.put_file("/proc/net/if_inet6", "");
    assert!(!detect::detect(&sys).ipv6, "IPv6 disabled: the file is empty");

    // A container: nothing at all.
    let det = detect::detect(&FakeSystem::new(false));
    assert!(
        !det.is_root
            && !det.systemd
            && det.nginx.is_none()
            && det.apache.is_none()
            && det.listeners.is_empty()
    );
}

/// Declines every overwrite.
struct Decline;
impl Interact for Decline {
    fn confirm_overwrite(&self, _path: &Path) -> bool {
        false
    }
    fn progress(&self, _line: &str) {}
}

fn in_temp(mut a: Answers, dir: &Path) -> Answers {
    a.data_dir = dir.join("data");
    a
}

#[test]
fn apply_domain_nginx_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let data_str = data.to_string_lossy().into_owned();
    let mut det = machine();
    det.nginx = Some(NginxLayout::Sites);
    det.certbot = true;
    let mut a = in_temp(answers(Mode::Domain), dir.path());
    a.domain = "brain.example.com".into();
    let plan = build(&a, &det);

    let sys = FakeSystem::new(true).with_programs(&["systemctl"]);
    sys.put_file("/usr/sbin/nologin", "");
    sys.healthy.lock().unwrap().insert("http://127.0.0.1:8787/health".into());
    let outcome = apply::apply(&plan, &sys, &AssumeYes, EN).unwrap();

    assert_eq!(outcome.url.as_deref(), Some("https://brain.example.com"));
    assert_eq!(outcome.healthy, Some(true));
    assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
    let key = outcome.admin_key.clone().unwrap();
    // The key printed is the one the server will accept.
    let store = memex_store::Store::open(&data.join("memex.db")).unwrap();
    assert!(memex_auth::accounts::admin_key_is_valid(&store, &key).unwrap());
    drop(store);

    let d = &data_str;
    let expected: Vec<String> = [
        "run nginx -t".into(),
        format!("run useradd --system --user-group --home-dir {d} --no-create-home --shell /usr/sbin/nologin memex"),
        format!("mkdir {d} 0700"),
        format!("run chmod 0700 {d}"),
        format!("run chown memex:memex {d}"),
        format!("mkdir {d}/bin 0755"),
        format!("run chown memex:memex {d}/bin"),
        format!("copy /usr/local/bin/memex {d}/bin/memex 0755"),
        format!("symlink /usr/local/bin/memex -> {d}/bin/memex"),
        "write /etc/nginx/sites-available/memex.conf 0644".into(),
        "symlink /etc/nginx/sites-enabled/memex.conf -> /etc/nginx/sites-available/memex.conf".into(),
        "run nginx -t".into(),
        "run systemctl reload-or-restart nginx".into(),
        "run certbot --nginx -d brain.example.com --non-interactive --agree-tos --redirect --register-unsafely-without-email".into(),
        "mkdir /etc/memex 0755".into(),
        "write /etc/memex/config.toml 0640".into(),
        "run chown root:memex /etc/memex/config.toml".into(),
        format!("run chown -R memex:memex {d}"),
        "write /etc/systemd/system/memex.service 0644".into(),
        "run systemctl daemon-reload".into(),
        "run systemctl enable --now memex.service".into(),
        "probe http://127.0.0.1:8787/health".into(),
        format!("write {d}/install-manifest.json 0644"),
        format!("run chown -R memex:memex {d}"),
    ]
    .into();
    assert_eq!(sys.log(), expected);

    // The configuration written is the one of the plan, and loads back.
    let written: Config = toml::from_str(&sys.file("/etc/memex/config.toml").unwrap()).unwrap();
    assert_eq!(written, plan.config);
    assert_eq!(sys.mode("/etc/memex/config.toml"), Some(0o640));
    let manifest = Manifest::load(&sys, &data).unwrap();
    assert!(manifest.installed_at > 0 && manifest.created_user);
    assert_eq!(manifest.proxy_files.len(), 2);

    let text = crate::commands::summary(EN, &plan, &outcome);
    assert!(text.contains(&format!("https://brain.example.com/setup?key={key}")), "{text}");
    assert!(text.contains("Everything else is configured in the app"), "{text}");

    // Installing again over an instance that has users: no new key.
    let service = memex_service::Service::open(&data).unwrap();
    let user = memex_core::User {
        id: memex_core::new_id(),
        email: "ada@example.test".into(),
        name: "Ada".into(),
        role: memex_core::Role::Admin,
        locale: "en".into(),
        disabled: false,
        created_at: 1,
    };
    service.store.create_user(&user, "hash").unwrap();
    drop(service);
    let outcome = apply::apply(&plan, &sys, &AssumeYes, EN).unwrap();
    assert_eq!(outcome.admin_key, None);
    assert!(crate::commands::summary(EN, &plan, &outcome).contains("memex reset"));
}

#[test]
fn apply_keeps_or_backs_up_existing_files_and_survives_certbot_failure() {
    let dir = tempfile::tempdir().unwrap();
    let mut det = machine();
    det.nginx = Some(NginxLayout::ConfD);
    det.certbot = true;
    let mut a = in_temp(answers(Mode::Domain), dir.path());
    a.domain = "brain.example.com".into();
    let plan = build(&a, &det);
    let site = "/etc/nginx/conf.d/memex.conf";

    // Declined: the hand-written file stays, with a warning.
    let sys = FakeSystem::new(true);
    sys.put_file(site, "# my own config\n");
    let outcome = apply::apply(&plan, &sys, &Decline, EN).unwrap();
    assert_eq!(sys.file(site).unwrap(), "# my own config\n");
    assert!(sys.file("/etc/nginx/conf.d/memex.conf.memex.bak").is_none());
    assert!(outcome.warnings.iter().any(|w| w.contains(site)), "{:?}", outcome.warnings);
    assert_eq!(outcome.healthy, Some(false), "nothing answers /health in this test");

    // Accepted: backed up once, then replaced; identical content is left alone.
    let sys = FakeSystem::new(true);
    sys.put_file(site, "# my own config\n");
    sys.respond("certbot", 1, "Saving debug log\nSome challenges have failed.\n");
    let outcome = apply::apply(&plan, &sys, &AssumeYes, EN).unwrap();
    assert_eq!(sys.file(site).unwrap(), proxy::nginx_site("brain.example.com", 8787, true));
    assert_eq!(sys.file("/etc/nginx/conf.d/memex.conf.memex.bak").unwrap(), "# my own config\n");
    // certbot failed: the instance is announced over HTTP, and says so.
    assert_eq!(outcome.url.as_deref(), Some("http://brain.example.com"));
    assert!(sys
        .file("/etc/memex/config.toml")
        .unwrap()
        .contains("public_url = \"http://brain.example.com\""));
    assert!(
        outcome.warnings.iter().any(|w| w.contains("Some challenges have failed.")),
        "{:?}",
        outcome.warnings
    );
    let writes = |sys: &FakeSystem| sys.log().iter().filter(|l| l.starts_with("write /etc/nginx")).count();
    assert_eq!(writes(&sys), 2);
    apply::apply(&plan, &sys, &Decline, EN).unwrap();
    assert_eq!(writes(&sys), 2, "unchanged file is not rewritten nor asked about");
    assert_eq!(sys.file("/etc/nginx/conf.d/memex.conf.memex.bak").unwrap(), "# my own config\n");

    // The web server configuration is already broken before we touch it:
    // say so, show the validator's output, and write nothing at all.
    let sys = FakeSystem::new(true);
    sys.put_file(site, "# my own config\n");
    sys.respond(
        "nginx -t",
        1,
        "nginx: [emerg] socket() [::]:80 failed (97: Address family not supported by protocol)",
    );
    let err = apply::apply(&plan, &sys, &AssumeYes, EN).unwrap_err().to_string();
    assert!(err.contains("existing nginx configuration is already invalid"), "{err}");
    assert!(err.contains("socket() [::]:80 failed"), "{err}");
    assert_eq!(sys.log(), ["run nginx -t"], "nothing but the check happened");
    assert_eq!(sys.file(site).unwrap(), "# my own config\n");
    let french = apply::apply(&plan, &sys, &AssumeYes, Ui { lang: "fr" }).unwrap_err().to_string();
    assert!(french.contains("déjà invalide") && french.contains("socket() [::]:80 failed"), "{french}");
}

#[test]
fn apply_rolls_back_the_site_when_the_web_server_rejects_it() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let mut det = machine();
    det.nginx = Some(NginxLayout::Sites);
    let mut a = in_temp(answers(Mode::Domain), dir.path());
    a.domain = "brain.example.com".into();
    let plan = build(&a, &det);
    let site = "/etc/nginx/sites-available/memex.conf";
    let link = "/etc/nginx/sites-enabled/memex.conf";

    // Fresh machine: the configuration is valid before, invalid with our site.
    let sys = FakeSystem::new(true);
    sys.respond_after("nginx -t", 1, 1, "nginx: [emerg] something in memex.conf:12");
    let err = apply::apply(&plan, &sys, &AssumeYes, EN).unwrap_err().to_string();
    assert!(err.contains("rejected the Memex site") && err.contains("memex.conf:12"), "{err}");
    assert!(sys.file(site).is_none(), "the site file was removed");
    assert!(!sys.exists(Path::new(link)), "the enabled link was removed");
    assert!(sys.file("/etc/nginx/sites-available/memex.conf.memex.bak").is_none());
    // Stopped there: no reload, no certbot, no configuration, no service, no manifest.
    let commands = sys.commands();
    assert!(
        !commands.iter().any(|c| c.contains("reload") || c.contains("certbot") || c.contains("enable")),
        "{commands:?}"
    );
    assert!(sys.file("/etc/memex/config.toml").is_none());
    assert!(Manifest::load(&sys, &data).is_none(), "nothing is recorded as installed");

    // A hand-written site was replaced: it comes back, and the backup made by this run goes away.
    let sys = FakeSystem::new(true);
    sys.put_file(site, "# my own config\n");
    sys.links.lock().unwrap().insert(link.into(), site.into());
    sys.respond_after("nginx -t", 1, 1, "nginx: [emerg] nope");
    apply::apply(&plan, &sys, &AssumeYes, EN).unwrap_err();
    assert_eq!(sys.file(site).unwrap(), "# my own config\n");
    assert!(sys.file("/etc/nginx/sites-available/memex.conf.memex.bak").is_none());
    assert!(sys.exists(Path::new(link)), "a link that was there before stays");

    // Apache on Debian: the site enabled by a2ensite is disabled again.
    let mut det = machine();
    det.apache = Some(ApacheFlavor::Debian);
    let plan = build(&a, &det);
    let sys = FakeSystem::new(true);
    sys.respond_after("apache2ctl configtest", 1, 1, "AH00526: Syntax error");
    let err = apply::apply(&plan, &sys, &AssumeYes, EN).unwrap_err().to_string();
    assert!(err.contains("AH00526"), "{err}");
    assert!(sys.file("/etc/apache2/sites-available/memex.conf").is_none());
    let commands = sys.commands();
    assert_eq!(commands.last().unwrap(), "a2dissite memex", "{commands:?}");
    // Already broken before us.
    let sys = FakeSystem::new(true);
    sys.respond("apache2ctl configtest", 1, "AH00526: Syntax error on line 3");
    let err = apply::apply(&plan, &sys, &AssumeYes, EN).unwrap_err().to_string();
    assert!(err.contains("existing Apache configuration is already invalid"), "{err}");
    assert_eq!(sys.log(), ["run apache2ctl configtest"]);
}

#[test]
fn domain_behind_nginx_without_systemd_rewrites_an_ip_mode_configuration() {
    // `memex install --mode domain --domain memex.test --proxy nginx --https off --no-systemd --yes`
    // as root in a container, over a previous `--mode ip` installation.
    let dir = tempfile::tempdir().unwrap();
    let mut det = machine();
    det.systemd = false;
    det.ipv6 = false;
    det.nginx = Some(NginxLayout::Sites);
    det.certbot = true;
    let mut a = in_temp(answers(Mode::Ip), dir.path());
    a.systemd = false;
    let sys = FakeSystem::new(true);
    let ip_plan = build(&a, &det);
    apply::apply(&ip_plan, &sys, &AssumeYes, EN).unwrap();
    let before: Config = toml::from_str(&sys.file("/etc/memex/config.toml").unwrap()).unwrap();
    assert_eq!(before.listen.to_string(), "0.0.0.0:8787");
    assert!(!before.trusted_proxy);
    assert_eq!(before.public_url, "http://203.0.113.7:8787");

    a.mode = Mode::Domain;
    a.domain = "memex.test".into();
    a.proxy = ProxyChoice::Nginx;
    a.https = HttpsChoice::Off;
    let plan = build(&a, &det);
    assert!(
        !plan.lines().iter().any(|l| l.contains("certbot") || l.contains("systemctl")),
        "{:?}",
        plan.lines()
    );
    assert!(plan.lines().contains(&"run? nginx -s reload".to_string()));
    assert!(!plan.file("/etc/nginx/sites-available/memex.conf").unwrap().contains("[::]"));
    let outcome = apply::apply(&plan, &sys, &AssumeYes, EN).unwrap();
    let after: Config = toml::from_str(&sys.file("/etc/memex/config.toml").unwrap()).unwrap();
    assert_eq!(after.listen.to_string(), "127.0.0.1:8787");
    assert!(after.trusted_proxy);
    assert_eq!(after.public_url, "http://memex.test");
    assert_eq!(outcome.url.as_deref(), Some("http://memex.test"));
    // The previous configuration is kept next to it.
    assert!(sys.file("/etc/memex/config.toml.memex.bak").unwrap().contains("0.0.0.0:8787"));
    // No service, no dedicated user: said in the summary, with the command on the PATH.
    let text = crate::commands::summary(EN, &plan, &outcome);
    assert!(text.contains("/usr/local/bin/memex serve --config /etc/memex/config.toml"), "{text}");
    assert!(text.contains("no dedicated system user"), "{text}");
    assert!(
        !sys.commands().iter().any(|c| c.starts_with("chown") || c.starts_with("useradd")),
        "{:?}",
        sys.commands()
    );

    // With HTTPS and a working certbot: https; port and custom values follow.
    a.https = HttpsChoice::Auto;
    a.port = 9100;
    let plan = build(&a, &det);
    apply::apply(&plan, &sys, &AssumeYes, EN).unwrap();
    let after: Config = toml::from_str(&sys.file("/etc/memex/config.toml").unwrap()).unwrap();
    assert_eq!(
        (after.listen.to_string().as_str(), after.public_url.as_str()),
        ("127.0.0.1:9100", "https://memex.test")
    );

    // A `memex` user left by an earlier installation keeps owning the data.
    det.user_exists = true;
    let plan = build(&a, &det);
    assert_eq!(plan.owner.as_deref(), Some("memex:memex"));
    assert!(!plan.lines().contains(&"create system user memex".to_string()));
    let sys = FakeSystem::new(true);
    let outcome = apply::apply(&plan, &sys, &AssumeYes, EN).unwrap();
    let d = a.data_dir.to_string_lossy().into_owned();
    let commands = sys.commands();
    for expected in [
        format!("chmod 0700 {d}"),
        format!("chown memex:memex {d}"),
        format!("chown -R memex:memex {d}"),
        "chown root:memex /etc/memex/config.toml".to_string(),
    ] {
        assert!(commands.contains(&expected), "missing `{expected}` in {commands:?}");
    }
    assert!(!crate::commands::summary(EN, &plan, &outcome).contains("no dedicated system user"));
}

#[test]
fn apply_quick_tunnel_reports_the_url_announced_by_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let plan = build(&in_temp(answers(Mode::TunnelQuick), dir.path()), &machine());
    // A stale URL from a previous run must not be reported.
    let store = memex_store::Store::open(&{
        std::fs::create_dir_all(&data).unwrap();
        data.join("memex.db")
    })
    .unwrap();
    store.set_setting("public_url", "https://stale.trycloudflare.com").unwrap();
    drop(store);

    let sys = FakeSystem::new(true);
    sys.healthy.lock().unwrap().insert("http://127.0.0.1:8787/health".into());
    // The "server": announces its URL a few seconds after starting.
    let db = data.join("memex.db");
    let ticks = std::sync::atomic::AtomicUsize::new(0);
    *sys.on_sleep.lock().unwrap() = Some(Box::new(move || {
        if ticks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 2 {
            let store = memex_store::Store::open(&db).unwrap();
            store.set_setting("public_url", "https://fresh-words.trycloudflare.com").unwrap();
        }
    }));
    let outcome = apply::apply(&plan, &sys, &AssumeYes, EN).unwrap();
    assert_eq!(outcome.url.as_deref(), Some("https://fresh-words.trycloudflare.com"));
    assert!(sys.log().iter().any(|l| l.starts_with("download https://github.com/cloudflare/cloudflared/")));
    let config = sys.file("/etc/memex/config.toml").unwrap();
    assert!(config.contains("mode = \"quick\"") && config.contains("public_url = \"\""), "{config}");
    let text = crate::commands::summary(EN, &plan, &outcome);
    let key = outcome.admin_key.unwrap();
    assert!(text.contains(&format!("https://fresh-words.trycloudflare.com/setup?key={key}")), "{text}");
    assert!(text.contains("changes every time") && text.contains("memex status"), "{text}");
    let french = crate::commands::summary(
        Ui { lang: "fr" },
        &plan,
        &apply::Outcome { admin_key: Some(key), ..outcome },
    );
    assert!(french.contains("memex status") && french != text);

    // The server never announces anything: say so instead of inventing a URL.
    *sys.on_sleep.lock().unwrap() = None;
    let outcome = apply::apply(&plan, &sys, &AssumeYes, EN).unwrap();
    assert_eq!(outcome.url, None);
    assert_eq!(outcome.warnings.len(), 1);
    assert!(crate::commands::summary(EN, &plan, &outcome).contains("memex status"));
}

#[test]
fn apply_without_systemd_prints_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let mut det = machine();
    det.is_root = false;
    det.systemd = false;
    det.current_exe = "/opt/memex".into();
    let mut a = in_temp(answers(Mode::Ip), dir.path());
    a.systemd = false;
    a.config_path = dir.path().join("config.toml");
    let plan = build(&a, &det);
    let sys = FakeSystem::new(false);
    let outcome = apply::apply(&plan, &sys, &AssumeYes, EN).unwrap();
    assert_eq!(
        sys.commands(),
        [format!("chmod 0700 {}", a.data_dir.display())],
        "nothing but the data directory mode"
    );
    assert_eq!(outcome.healthy, None);
    assert!(outcome.admin_key.is_some());
    let text = crate::commands::summary(EN, &plan, &outcome);
    assert!(text.contains(&format!("/opt/memex serve --config {}", a.config_path.display())), "{text}");
}

fn installed_manifest(sys: &FakeSystem, data: &Path, created_user: bool) {
    let manifest = Manifest {
        version: "0.1.0".into(),
        mode: "domain".into(),
        data_dir: data.to_path_buf(),
        config_path: "/etc/memex/config.toml".into(),
        binary: Some(data.join("bin/memex")),
        link: Some("/usr/local/bin/memex".into()),
        unit: Some(systemd::UNIT_PATH.into()),
        proxy: Some("nginx".into()),
        proxy_files: vec![
            "/etc/nginx/sites-available/memex.conf".into(),
            "/etc/nginx/sites-enabled/memex.conf".into(),
        ],
        cloudflared: Some("/usr/local/bin/cloudflared".into()),
        created_user,
        ..Manifest::default()
    };
    manifest.save(sys).unwrap();
    sys.log.lock().unwrap().clear();
}

#[test]
fn uninstall_removes_only_what_was_installed() {
    let data = Path::new("/var/lib/memex");
    let config = Path::new("/etc/memex/config.toml");
    let sys = FakeSystem::new(true).with_programs(&["systemctl"]);
    sys.put_dir("/var/lib/memex");
    sys.put_file("/etc/nginx/sites-available/memex.conf", "ours");
    sys.put_file("/etc/nginx/sites-available/memex.conf.memex.bak", "theirs");
    sys.put_file("/etc/nginx/nginx.conf", "main");
    sys.put_file("/etc/memex/config.toml", "config");
    installed_manifest(&sys, data, true);

    let report = uninstall::uninstall(&sys, data, config, false).unwrap();
    assert_eq!(report, uninstall::Report { kept_data: Some(data.to_path_buf()), manifest_missing: false });
    assert_eq!(
        sys.log(),
        [
            "run systemctl disable --now memex.service",
            "remove /etc/systemd/system/memex.service",
            "run systemctl daemon-reload",
            "remove /etc/nginx/sites-available/memex.conf",
            "rename /etc/nginx/sites-available/memex.conf.memex.bak /etc/nginx/sites-available/memex.conf",
            "remove /etc/nginx/sites-enabled/memex.conf",
            "run nginx -t",
            "run systemctl reload nginx",
            "remove /usr/local/bin/memex",
            "remove /usr/local/bin/cloudflared",
            "remove /var/lib/memex/bin/memex",
            "remove /var/lib/memex/bin/memex.previous",
            "remove /var/lib/memex/install-manifest.json",
        ]
    );
    // The file that was there before Memex is back; nginx itself and the configuration are untouched.
    assert_eq!(sys.file("/etc/nginx/sites-available/memex.conf").unwrap(), "theirs");
    assert_eq!(sys.file("/etc/nginx/nginx.conf").unwrap(), "main");
    assert_eq!(sys.file("/etc/memex/config.toml").unwrap(), "config");
    assert!(!sys.commands().iter().any(|c| c.contains("userdel")));

    // Purge: data, configuration and the user the installer created.
    installed_manifest(&sys, data, true);
    let report = uninstall::uninstall(&sys, data, config, true).unwrap();
    assert_eq!(report.kept_data, None);
    let log = sys.log();
    for expected in [
        "remove-dir /var/lib/memex",
        "remove /etc/memex/config.toml",
        "remove-dir /etc/memex",
        "run userdel memex",
    ] {
        assert!(log.contains(&expected.to_string()), "missing {expected}: {log:?}");
    }
    assert!(!sys.exists(data));

    // A user that existed before the installation is never deleted; a broken
    // proxy configuration is not reloaded.
    sys.put_dir("/var/lib/memex");
    installed_manifest(&sys, data, false);
    sys.respond("nginx -t", 1, "");
    uninstall::uninstall(&sys, data, Path::new("/srv/custom/memex.toml"), true).unwrap();
    let commands = sys.commands();
    assert!(!commands.iter().any(|c| c.contains("userdel") || c.contains("reload nginx")), "{commands:?}");
    assert!(!sys.log().contains(&"remove-dir /srv/custom".to_string()));

    // No manifest: the default files only, and it is reported.
    let sys = FakeSystem::new(true);
    let report = uninstall::uninstall(&sys, data, config, false).unwrap();
    assert!(report.manifest_missing);
    assert_eq!(
        sys.log(),
        [
            "remove /etc/systemd/system/memex.service",
            "remove /usr/local/bin/memex",
            "remove /var/lib/memex/bin/memex",
            "remove /var/lib/memex/bin/memex.previous",
            "remove /var/lib/memex/install-manifest.json",
        ]
    );
}

#[test]
fn reset_links_and_erase() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let config_path = dir.path().join("config.toml");
    let mut config = Config { data_dir: data.clone(), ..Config::default() };
    config.save(&config_path).unwrap();

    let service = memex_service::Service::open(&data).unwrap();
    let store = &service.store;
    let user = |name: &str, role, disabled, created_at| {
        let u = memex_core::User {
            id: memex_core::new_id(),
            email: format!("{name}@example.test"),
            name: name.to_string(),
            role,
            locale: "en".into(),
            disabled,
            created_at,
        };
        store.create_user(&u, "hash").unwrap();
        u
    };
    use memex_core::Role;
    let grace = user("grace", Role::Admin, false, 20);
    user("ada", Role::Admin, false, 10);
    user("old", Role::Admin, true, 1);
    user("bob", Role::Member, false, 5);
    let admins = reset::administrators(store).unwrap();
    assert_eq!(admins.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["ada", "grace"]);

    // URL: local address, then what the server announced, then the configuration.
    assert_eq!(reset::instance_url(&config, Some(store)), "http://127.0.0.1:8787");
    config.listen = "0.0.0.0:8080".parse().unwrap();
    assert_eq!(reset::instance_url(&config, None), "http://127.0.0.1:8080");
    store.set_setting("public_url", "https://x.trycloudflare.com/").unwrap();
    assert_eq!(reset::instance_url(&config, Some(store)), "https://x.trycloudflare.com");
    config.public_url = "https://brain.example.com".into();

    let link = reset::password_link(store, &config, &grace).unwrap();
    let token = link.strip_prefix("https://brain.example.com/reset-password?token=").unwrap();
    assert_eq!(memex_auth::accounts::peek_password_reset(store, token).unwrap().id, grace.id);
    assert_eq!(reset::setup_link("https://b.example/", "k"), "https://b.example/setup?key=k");

    let brain_dir = data.join("brains/agency");
    std::fs::create_dir_all(&brain_dir).unwrap();
    std::fs::write(brain_dir.join("a.md"), "x").unwrap();
    std::fs::create_dir_all(data.join("bin")).unwrap();
    std::fs::write(data.join("bin/memex"), "binary").unwrap();
    drop(service);

    // Erase: backup first, service stopped and restarted, fresh instance after.
    let sys = FakeSystem::new(true).with_programs(&["systemctl"]);
    sys.put_file(
        systemd::UNIT_PATH,
        &format!("ExecStart=/x/memex serve --config {}\n", config_path.display()),
    );
    let erased = reset::erase(&sys, &config, &config_path, true).unwrap();
    // The system service serves another instance: it is left alone.
    let other = FakeSystem::new(true).with_programs(&["systemctl"]);
    other.put_file(systemd::UNIT_PATH, "ExecStart=/x/memex serve --config /etc/memex/config.toml\n");
    assert!(!systemd::is_active_for(&other, &config_path) && other.commands().is_empty());
    let backup = erased.backup.unwrap();
    assert!(backup.starts_with(data.join("backups")));
    assert!(crate::backup::inspect(&backup).unwrap().file_count >= 3);
    assert_eq!(
        sys.commands(),
        [
            "systemctl is-active --quiet memex.service",
            "systemctl stop memex.service",
            "systemctl start memex.service"
        ]
    );
    assert!(!brain_dir.exists());
    assert_eq!(std::fs::read_to_string(data.join("bin/memex")).unwrap(), "binary", "the binary is kept");
    assert!(config_path.exists());
    let store = memex_store::Store::open(&data.join("memex.db")).unwrap();
    assert_eq!(store.count_users().unwrap(), 0);
    assert!(memex_auth::accounts::admin_key_is_valid(&store, &erased.admin_key).unwrap());
    drop(store);

    // Without backup; and nothing to erase at all.
    let erased = reset::erase(&FakeSystem::new(false), &config, &config_path, false).unwrap();
    assert!(erased.backup.is_none());
    let empty = Config { data_dir: dir.path().join("nothing"), ..Config::default() };
    assert!(reset::erase(&sys, &empty, &config_path, true).is_err());
}

#[test]
fn every_message_used_by_the_assistant_is_translated() {
    // Keys referenced in the sources of this crate must exist in the
    // catalog (the i18n crate checks English/French parity).
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![src];
    let mut keys = std::collections::BTreeSet::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                for part in text.split("\"cli-").skip(1) {
                    let key: String = part
                        .chars()
                        .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
                        .collect();
                    if !key.is_empty() && part[key.len()..].starts_with('"') {
                        keys.insert(format!("cli-{key}"));
                    }
                }
            }
        }
    }
    assert!(keys.len() > 80, "found only {} keys", keys.len());
    let catalog =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../locales/en/cli.ftl"))
            .unwrap();
    let defined: std::collections::BTreeSet<&str> =
        catalog.lines().filter_map(|l| l.split_once(" = ")).map(|(key, _)| key).collect();
    let missing: Vec<_> = keys.iter().filter(|k| !defined.contains(k.as_str())).collect();
    assert!(missing.is_empty(), "missing from locales/en/cli.ftl: {missing:?}");
    let unused: Vec<_> = defined.iter().filter(|k| !keys.contains(**k)).collect();
    assert!(unused.is_empty(), "defined in locales/en/cli.ftl but never used: {unused:?}");
}
