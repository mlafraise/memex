//! `memex serve`: runs the HTTP server.

use crate::config::{Config, TlsMode, TunnelMode};
use crate::{tunnel, update};
use anyhow::{Context, Result};
use futures_util::StreamExt;
use memex_api::{ApiOptions, AppState};
use memex_service::Service;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

pub async fn run(config: Config) -> Result<()> {
    // If the previous self-update never managed to boot, go back to the old
    // binary before doing anything else.
    if let Ok(binary) = std::env::current_exe() {
        if update::rollback_if_boot_failed(&config.data_dir, &binary) {
            anyhow::bail!("the last update failed to start and was rolled back; restarting");
        }
    }

    let svc = Arc::new(
        Service::open(&config.data_dir)
            .with_context(|| format!("cannot open data directory {}", config.data_dir.display()))?,
    );

    let public_url = initial_public_url(&config);
    let handle = tokio::runtime::Handle::current();

    // The updater needs the app state to notify admins, and the app state
    // needs the updater: the notification goes through a late-bound slot.
    let state_slot: Arc<std::sync::OnceLock<AppState>> = Arc::new(std::sync::OnceLock::new());
    let updater = {
        let (slot, handle) = (state_slot.clone(), handle.clone());
        update::Updater::new(
            svc.store.clone(),
            update::UpdateOptions {
                data_dir: Some(config.data_dir.clone()),
                on_available: Arc::new(move |version: String| {
                    let Some(state) = slot.get().cloned() else { return };
                    handle.spawn(async move {
                        let url = format!("{}/admin/updates", state.public_url());
                        let params = memex_api::notifier::params(&[
                            ("version", &version),
                            ("current", env!("CARGO_PKG_VERSION")),
                            ("url", &url),
                        ]);
                        state.notify_admins(memex_notify::Event::UpdateAvailable, params).await;
                    });
                }),
                ..update::UpdateOptions::default()
            },
        )
    };

    let state = AppState::new(
        svc.clone(),
        ApiOptions {
            public_url: public_url.clone(),
            trusted_proxy: config.trusted_proxy,
            updater: updater.clone(),
            integrations: config.integrations()?,
            notify_allow_private: config.notify_allow_private,
            ..Default::default()
        },
    );
    let _ = state_slot.set(state.clone());
    // Keep the database copy current: the installer and `memex status` read it.
    svc.store.set_setting("public_url", &public_url)?;

    announce_setup(&svc, &public_url)?;
    spawn_housekeeping(svc.clone());
    // Semantic search: where the model is downloaded from when an admin
    // enables it, and the worker that keeps vectors up to date. Both are
    // idle until it is enabled.
    svc.semantic_configure(|c| c.fetcher = Some(Arc::new(crate::model::ReleaseFetcher::new())));
    svc.semantic_start();
    updater.spawn();

    // Dropping the handle stops cloudflared, so it lives until we return.
    let _tunnel = {
        let state = state.clone();
        tunnel::start(
            &config,
            Arc::new(move |url: String| {
                tracing::info!("public URL is now {url}");
                state.set_public_url(&url);
            }),
        )
        .context("cannot start the tunnel")?
    };

    let app = memex_api::app(state).into_make_service_with_connect_info::<SocketAddr>();
    tracing::info!("memex {} listening on {} — {public_url}", env!("CARGO_PKG_VERSION"), config.listen);

    match config.tls.mode {
        TlsMode::Off => {
            let listener = tokio::net::TcpListener::bind(config.listen)
                .await
                .with_context(|| format!("cannot listen on {}", config.listen))?;
            update::confirm_boot(&config.data_dir);
            axum::serve(listener, app).with_graceful_shutdown(shutdown()).await?;
        }
        TlsMode::Acme => {
            anyhow::ensure!(!config.tls.domain.is_empty(), "tls.mode = \"acme\" requires tls.domain");
            let cache = config.data_dir.join("acme");
            std::fs::create_dir_all(&cache)?;
            let mut acme = rustls_acme::AcmeConfig::new([config.tls.domain.clone()])
                .contact(
                    Some(config.tls.email.clone()).filter(|e| !e.is_empty()).map(|e| format!("mailto:{e}")),
                )
                .cache(rustls_acme::caches::DirCache::new(cache))
                .directory_lets_encrypt(!config.tls.staging)
                .state();
            let acceptor = acme.axum_acceptor(acme.default_rustls_config());
            // Certificates are ordered and renewed by this task (TLS-ALPN-01,
            // so only port 443 has to be reachable).
            tokio::spawn(async move {
                while let Some(event) = acme.next().await {
                    match event {
                        Ok(ok) => tracing::info!("certificate: {ok:?}"),
                        Err(e) => tracing::warn!("certificate: {e}"),
                    }
                }
            });
            spawn_http_redirect(&config);
            let server_handle = axum_server::Handle::new();
            {
                let server_handle = server_handle.clone();
                tokio::spawn(async move {
                    shutdown().await;
                    server_handle.graceful_shutdown(Some(Duration::from_secs(10)));
                });
            }
            update::confirm_boot(&config.data_dir);
            axum_server::bind(config.listen)
                .handle(server_handle)
                .acceptor(acceptor)
                .serve(app)
                .await
                .with_context(|| format!("cannot listen on {}", config.listen))?;
        }
    }
    Ok(())
}

/// The URL used in links until something better is known.
fn initial_public_url(config: &Config) -> String {
    if !config.public_url.is_empty() {
        return config.public_url.trim_end_matches('/').to_string();
    }
    if config.tls.mode == TlsMode::Acme && !config.tls.domain.is_empty() {
        return format!("https://{}", config.tls.domain);
    }
    if config.tunnel.mode == TunnelMode::Quick {
        // Replaced as soon as cloudflared announces the tunnel address.
        return format!("http://127.0.0.1:{}", config.listen.port());
    }
    // Listening on every interface: links must carry a real address, never
    // one taken from a request's Host header.
    let ip = if config.listen.ip().is_unspecified() { outbound_ip() } else { config.listen.ip() };
    format!("http://{}", SocketAddr::new(ip, config.listen.port()))
}

/// The address this machine uses to reach the outside (no packet is sent).
fn outbound_ip() -> IpAddr {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("192.0.2.1:9")?;
            s.local_addr()
        })
        .map(|a| a.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
}

/// With built-in HTTPS, port 80 only redirects to it. Best effort: the port
/// may be unavailable, which does not prevent HTTPS from working.
fn spawn_http_redirect(config: &Config) {
    use axum::http::{header, StatusCode, Uri};
    use axum::response::IntoResponse;
    let domain = config.tls.domain.clone();
    let addr = SocketAddr::new(config.listen.ip(), 80);
    tokio::spawn(async move {
        let listener = match tokio::net::TcpListener::bind(addr).await {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!("cannot listen on {addr} for HTTP→HTTPS redirects: {e}");
                return;
            }
        };
        let app = axum::Router::new().fallback(move |uri: Uri| {
            let target =
                format!("https://{domain}{}", uri.path_and_query().map(|p| p.as_str()).unwrap_or("/"));
            async move { (StatusCode::PERMANENT_REDIRECT, [(header::LOCATION, target)]).into_response() }
        });
        let _ = axum::serve(listener, app).await;
    });
}

/// On an instance nobody has claimed yet, makes sure there is a way in: if
/// no admin key exists (server started without the installer), create one
/// and print the setup link.
fn announce_setup(svc: &Service, public_url: &str) -> Result<()> {
    if !memex_auth::accounts::setup_required(&svc.store)? {
        return Ok(());
    }
    if svc.store.get_setting("admin_key_hash")?.is_some() {
        tracing::info!("waiting for first-time setup with the admin key printed by the installer");
        return Ok(());
    }
    let key = memex_auth::accounts::create_admin_key(&svc.store)?;
    tracing::info!("first-time setup: open {public_url}/setup?key={key}");
    Ok(())
}

/// Hourly cleanup of expired sessions, codes and tokens, of accounts whose
/// address was never confirmed, and of the trash once it is older than the
/// retention the instance sets; then the histories are compacted. The first
/// pass runs as the server starts.
fn spawn_housekeeping(svc: Arc<Service>) {
    // Encrypted brains nobody uses leave memory with their keys.
    let idle = svc.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        loop {
            tick.tick().await;
            let svc = idle.clone();
            let _ = tokio::task::spawn_blocking(move || {
                svc.close_idle_brains();
                // Reads noted since the last pass, in one transaction.
                if let Err(e) = svc.flush_reads() {
                    tracing::warn!("cannot record when notes were read: {e}");
                }
                release_freed_memory();
            })
            .await;
        }
    });
    // Search indexes nobody uses give their memory and threads back; the
    // look is cheap, and frequent so that a writer does not outlive the
    // burst of saves it served by much.
    let indexes = svc.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(memex_service::INDEX_WRITER_IDLE_SECS));
        loop {
            tick.tick().await;
            let svc = indexes.clone();
            let _ = tokio::task::spawn_blocking(move || svc.close_idle_indexes()).await;
        }
    });
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            let svc = svc.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = svc.store.purge_expired();
                match memex_auth::accounts::purge_unverified(&svc.store) {
                    Ok(0) => {}
                    Ok(n) => tracing::info!("removed {n} account(s) whose address was never confirmed"),
                    Err(e) => tracing::warn!("cannot remove unconfirmed accounts: {e}"),
                }
                match svc.purge_trash(memex_core::now()) {
                    Ok(0) => {}
                    Ok(n) => tracing::info!("destroyed {n} deleted brain(s) older than the trash retention"),
                    Err(e) => tracing::warn!("cannot empty the trash: {e}"),
                }
                match svc.compact_histories() {
                    Ok(done) if done.histories == 0 => {}
                    Ok(done) => tracing::info!(
                        "compacted {} histor{}: {} object(s) packed, {} loose file(s) and {} pack(s) removed",
                        done.histories,
                        if done.histories == 1 { "y" } else { "ies" },
                        done.packed,
                        done.loose_removed,
                        done.packs_removed
                    ),
                    Err(e) => tracing::warn!("cannot compact the histories: {e}"),
                }
            })
            .await;
        }
    });
}

async fn shutdown() {
    let ctrl_c = tokio::signal::ctrl_c();
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("cannot install SIGTERM handler");
    tokio::select! {
        _ = ctrl_c => {},
        _ = term.recv() => {},
    }
}

/// Hands the memory freed since the last call back to the system. The GNU
/// allocator keeps what short-lived threads (index writers, mostly) freed
/// in per-thread pools that nothing else may ever use again; other
/// allocators return it by themselves.
fn release_freed_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: `malloc_trim` only asks the allocator to release free pages;
    // it is safe to call at any time from any thread.
    unsafe {
        libc::malloc_trim(0);
    }
}
