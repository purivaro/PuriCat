//! SQL Server with ring as the process's TLS provider. tiberius uses the provider a process
//! installed, else aws-lc-rs; in the app, the updater installs ring when it first checks for
//! an update, so a session may run on either. `live_sqlserver.rs` covers aws-lc-rs; this file
//! is its own process, because the provider can be installed only once.
//! Same opt-in as `live_sqlserver.rs`.

use puricat_core::db::Session;
use puricat_core::model::{ConnectionProfile, TlsMode};
use serde_json::json;

#[tokio::test]
async fn sql_server_connects_with_ring_as_the_provider() {
    let Some((user, host, port)) = std::env::var("PURICAT_TEST_SQLSERVER").ok().and_then(|s| {
        let (user, rest) = s.split_once('@')?;
        let (host, port) = rest.rsplit_once(':')?;
        Some((
            user.to_string(),
            host.to_string(),
            port.parse::<u16>().ok()?,
        ))
    }) else {
        eprintln!("skipped: PURICAT_TEST_SQLSERVER is not set");
        return;
    };
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("the first provider of this process");
    let password = std::env::var("PURICAT_TEST_SQLSERVER_PASSWORD").unwrap_or_default();
    for tls in [TlsMode::Disable, TlsMode::Prefer, TlsMode::Require] {
        let profile: ConnectionProfile = serde_json::from_value(json!({
            "name": "ring", "engine": "sqlserver", "host": host, "port": port,
            "username": user, "tls": tls,
        }))
        .unwrap();
        let session = Session::connect(&profile.normalized().unwrap(), Some(&password))
            .await
            .unwrap_or_else(|e| panic!("{tls:?}: {e}"));
        assert!(!session.list_databases().await.unwrap().is_empty());
        session.close().await;
    }
}
