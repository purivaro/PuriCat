use serde::{Deserialize, Serialize};

use crate::{Error, Result};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Mysql,
    Postgres,
    /// A database file on this computer. No server, host, user or password.
    Sqlite,
    /// Connect, browse and read rows so far (ADR 0032).
    Sqlserver,
}

impl Engine {
    pub fn default_port(self) -> u16 {
        match self {
            Engine::Mysql => 3306,
            Engine::Postgres => 5432,
            Engine::Sqlite => 0,
            Engine::Sqlserver => 1433,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    #[default]
    Development,
    Staging,
    Production,
}

/// A colour the person gives a connection, to tell it apart in the tree, the tabs and the
/// title bar. A fixed set, so that each reads in the light and the dark theme alike.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionColor {
    Red,
    Orange,
    Amber,
    Green,
    Teal,
    Blue,
    Violet,
    Pink,
    Gray,
}

/// The longest name of a group of connections.
pub const MAX_GROUP_CHARS: usize = 60;

/// TLS policy, named after the PostgreSQL `sslmode` values and mapped per engine.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TlsMode {
    Disable,
    /// Use TLS when the server offers it. Not protected against downgrade.
    #[default]
    Prefer,
    /// Encrypt, but do not verify the server certificate.
    Require,
    /// Encrypt and verify the certificate chain.
    VerifyCa,
    /// Encrypt, verify the chain and the host name.
    VerifyFull,
}

/// Reach the database through an SSH tunnel: the system's `ssh` forwards a local port to the
/// database's host and port as the SSH server sees them. `ssh` reads the user's own settings
/// (`~/.ssh/config` aliases, keys, agent, jump hosts); only keys are used, never a password.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SshTunnel {
    /// A host name, an address, or a `Host` alias of `~/.ssh/config`.
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub user: Option<String>,
    /// A private key file; without one, ssh's own settings choose the key.
    #[serde(default)]
    pub identity_file: Option<String>,
}

/// A saved connection. Secrets are *not* part of the profile; they live in the OS
/// credential store keyed by the profile id (see `secrets`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionProfile {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub engine: Engine,
    #[serde(default)]
    pub environment: Environment,
    /// Empty for SQLite, like the port and the user name: a file has none of them.
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    /// Default database. Optional for MySQL; PostgreSQL falls back to `postgres`.
    #[serde(default)]
    pub database: Option<String>,
    /// SQLite only: the database file, as an absolute path.
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub tls: TlsMode,
    /// Extra CA bundle (PEM) used with `verify-ca` / `verify-full`.
    #[serde(default)]
    pub tls_ca_path: Option<String>,
    /// Connect through an SSH tunnel. The host and port above are then as the SSH server
    /// sees them (often `127.0.0.1`).
    #[serde(default)]
    pub ssh: Option<SshTunnel>,
    /// Ask the server to reject writes for every session PuriCat opens.
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    /// The folder of the explorer the connection is shown in; `None` at the top level.
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub color: Option<ConnectionColor>,
    #[serde(default = "default_timeout")]
    pub connect_timeout_secs: u32,
    /// Saves touching more rows than this always go through the review step.
    #[serde(default = "default_review_rows")]
    pub bulk_review_rows: u32,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub last_used_at: Option<i64>,
}

fn default_timeout() -> u32 {
    10
}

fn default_review_rows() -> u32 {
    10
}

impl ConnectionProfile {
    /// Trim user input and reject profiles that cannot possibly connect.
    pub fn normalized(mut self) -> Result<Self> {
        self.name = self.name.trim().to_string();
        self.host = self.host.trim().to_string();
        self.username = self.username.trim().to_string();
        self.database = clean_opt(self.database);
        self.file = clean_opt(self.file);
        self.tls_ca_path = clean_opt(self.tls_ca_path);
        self.tags = self
            .tags
            .iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        self.tags.dedup();
        // Spaces inside a group's name are kept as one, so "Web  sites" and "Web sites" are
        // one folder.
        self.group =
            clean_opt(self.group).map(|g| g.split_whitespace().collect::<Vec<_>>().join(" "));
        if let Some(group) = &self.group {
            if group.chars().count() > MAX_GROUP_CHARS {
                return Err(Error::Invalid(format!(
                    "A group's name takes at most {MAX_GROUP_CHARS} characters"
                )));
            }
        }

        if self.name.is_empty() {
            return Err(Error::Invalid("Connection name is required".into()));
        }
        self.connect_timeout_secs = self.connect_timeout_secs.clamp(1, 120);
        if self.engine == Engine::Sqlite {
            let Some(file) = &self.file else {
                return Err(Error::Invalid("Choose the SQLite file to open".into()));
            };
            // A relative path would depend on where the app happened to be started.
            if !std::path::Path::new(file).is_absolute() {
                return Err(Error::Invalid(
                    "Give the full path of the SQLite file (it must start at the root of the disk)"
                        .into(),
                ));
            }
            // Nothing of a server applies to a file.
            self.host.clear();
            self.username.clear();
            self.port = 0;
            self.database = None;
            self.tls = TlsMode::Disable;
            self.tls_ca_path = None;
            self.ssh = None;
            return Ok(self);
        }
        self.file = None;
        if self.host.is_empty() {
            return Err(Error::Invalid("Host is required".into()));
        }
        if self.port == 0 {
            return Err(Error::Invalid("Port must be between 1 and 65535".into()));
        }
        if self.username.is_empty() {
            return Err(Error::Invalid("Username is required".into()));
        }
        // PuriCat's read-only mode is the server's own refusal to write; SQL Server has no
        // such session setting, and an imitation would only look the same.
        if self.engine == Engine::Sqlserver && self.read_only {
            return Err(Error::Invalid(
                "SQL Server has no read-only session for PuriCat to ask for. Turn “Read-only” \
                 off, and connect with an account that can only read (for example a member of \
                 db_datareader)"
                    .into(),
            ));
        }
        // `HOST\INSTANCE` asks the SQL Server Browser for the instance's port, which this
        // version does not do; `HOST,PORT` is how SQL Server's own tools spell a port.
        if self.engine == Engine::Sqlserver && self.host.contains(['\\', ',']) {
            return Err(Error::Invalid(
                "Enter the server's host alone, and its port under Port. A named instance \
                 (HOST\\INSTANCE) is reached by its own TCP port: SQL Server Configuration \
                 Manager shows it under the instance's TCP/IP"
                    .into(),
            ));
        }
        self.ssh = match self.ssh.take() {
            Some(ssh) => ssh.normalized()?,
            None => None,
        };
        // The certificate names the database server; through a tunnel PuriCat reaches it at
        // 127.0.0.1, so a check of the name would always fail. SQL Server's driver is told the
        // name to check, the host of the profile, so there it works.
        if self.ssh.is_some() && self.tls == TlsMode::VerifyFull && self.engine != Engine::Sqlserver
        {
            return Err(Error::Invalid(
                "Checking the server's name in its certificate cannot work through an SSH tunnel: \
                 choose “Verify the certificate” or “Require” instead"
                    .into(),
            ));
        }
        Ok(self)
    }
}

impl SshTunnel {
    /// Trimmed and checked; `None` when no SSH host is given. A value that `ssh` would read
    /// as an option (starting with `-`) or that holds spaces is refused.
    pub fn normalized(mut self) -> Result<Option<Self>> {
        self.host = self.host.trim().to_string();
        self.user = clean_opt(self.user);
        self.identity_file = clean_opt(self.identity_file);
        if self.host.is_empty() {
            return Ok(None);
        }
        let word = |what: &str, v: &str| -> Result<()> {
            if v.starts_with('-') || v.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(Error::Invalid(format!(
                    "The SSH {what} cannot start with “-” or hold spaces"
                )));
            }
            Ok(())
        };
        word("host", &self.host)?;
        if let Some(user) = &self.user {
            word("user", user)?;
            if user.contains('@') {
                return Err(Error::Invalid("The SSH user is a name, without “@”".into()));
            }
        }
        if let Some(key) = &self.identity_file {
            if key.starts_with('-') || key.chars().any(char::is_control) {
                return Err(Error::Invalid(
                    "The SSH key file is not a usable path".into(),
                ));
            }
            if !(key.starts_with('/') || key.starts_with("~/")) {
                return Err(Error::Invalid(
                    "Give the SSH key file's full path (starting with / or ~/)".into(),
                ));
            }
        }
        if self.port == Some(0) {
            return Err(Error::Invalid(
                "The SSH port must be between 1 and 65535".into(),
            ));
        }
        Ok(Some(self))
    }
}

fn clean_opt(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ConnectionProfile {
        serde_json::from_value(serde_json::json!({
            "name": "  Local PG ", "engine": "postgres", "host": " localhost ",
            "port": 5432, "username": "app", "database": "  ",
            "tags": ["a", " ", " b "]
        }))
        .unwrap()
    }

    #[test]
    fn defaults_are_safe_and_input_is_trimmed() {
        let p = sample().normalized().unwrap();
        assert_eq!(p.name, "Local PG");
        assert_eq!(p.host, "localhost");
        assert_eq!(p.database, None);
        assert_eq!(p.tags, vec!["a", "b"]);
        assert_eq!(p.environment, Environment::Development);
        assert_eq!(p.tls, TlsMode::Prefer);
        assert_eq!(p.connect_timeout_secs, 10);
        assert_eq!(p.bulk_review_rows, 10);
    }

    #[test]
    fn a_group_and_a_colour_are_kept_as_given_and_tidied() {
        let p = sample().normalized().unwrap();
        assert_eq!((p.group.clone(), p.color), (None, None));
        let mut grouped = sample();
        grouped.group = Some("  Web \t sites ".into());
        grouped.color = Some(ConnectionColor::Teal);
        let grouped = grouped.normalized().unwrap();
        assert_eq!(grouped.group.as_deref(), Some("Web sites"));
        assert_eq!(serde_json::to_value(grouped.color).unwrap(), "teal");
        let mut blank = sample();
        blank.group = Some("   ".into());
        assert_eq!(blank.normalized().unwrap().group, None);
        let mut long = sample();
        long.group = Some("ก".repeat(MAX_GROUP_CHARS + 1));
        assert!(long.normalized().is_err());
        // A SQLite profile keeps them too: they are about the explorer, not the server.
        let mut file = sample();
        file.engine = Engine::Sqlite;
        file.file = Some("/tmp/a.db".into());
        file.group = Some("Files".into());
        file.color = Some(ConnectionColor::Gray);
        let file = file.normalized().unwrap();
        assert_eq!(
            (file.group.as_deref(), file.color),
            (Some("Files"), Some(ConnectionColor::Gray))
        );
        // Profiles saved before groups existed read as having none.
        let old: ConnectionProfile = serde_json::from_value(serde_json::json!({
            "name": "x", "engine": "mysql", "host": "h", "port": 3306
        }))
        .unwrap();
        assert_eq!((old.group, old.color), (None, None));
        assert!(
            serde_json::from_value::<ConnectionProfile>(serde_json::json!({
                "name": "x", "engine": "mysql", "color": "chartreuse"
            }))
            .is_err()
        );
    }

    #[test]
    fn sql_server_has_no_read_only_session_to_ask_for() {
        let mut p = sample();
        p.engine = Engine::Sqlserver;
        p.port = 1433;
        assert!(p.clone().normalized().is_ok());
        p.read_only = true;
        let refused = p.clone().normalized().unwrap_err().to_string();
        assert!(refused.contains("db_datareader"), "{refused}");
        p.read_only = false;
        for host in [r"db.example\SQLEXPRESS", "db.example,1433"] {
            p.host = host.into();
            let refused = p.clone().normalized().unwrap_err().to_string();
            assert!(refused.contains("named instance"), "{host}: {refused}");
        }
    }

    #[test]
    fn rejects_incomplete_profiles() {
        let mut p = sample();
        p.host = " ".into();
        assert!(matches!(p.normalized(), Err(Error::Invalid(_))));
        let mut p = sample();
        p.port = 0;
        assert!(p.normalized().is_err());
    }

    #[test]
    fn a_sqlite_profile_is_a_file_and_nothing_else() {
        let sqlite = |file: Option<&str>| -> Result<ConnectionProfile> {
            serde_json::from_value::<ConnectionProfile>(serde_json::json!({
                "name": "Notes", "engine": "sqlite", "file": file,
                "host": "db.example", "port": 3306, "username": "root", "database": "shop",
                "tls": "verify-full", "tlsCaPath": "/tmp/ca.pem"
            }))
            .unwrap()
            .normalized()
        };
        let p = sqlite(Some("  /Users/me/notes.sqlite ")).unwrap();
        assert_eq!(p.file.as_deref(), Some("/Users/me/notes.sqlite"));
        assert_eq!((p.host.as_str(), p.port, p.username.as_str()), ("", 0, ""));
        assert_eq!(
            (p.database, p.tls, p.tls_ca_path),
            (None, TlsMode::Disable, None)
        );
        // A file is required, and a relative path is not accepted.
        assert!(matches!(sqlite(None), Err(Error::Invalid(_))));
        assert!(matches!(sqlite(Some("  ")), Err(Error::Invalid(_))));
        assert!(matches!(
            sqlite(Some("notes.sqlite")),
            Err(Error::Invalid(_))
        ));
        // A profile saved before SQLite existed has no `file`, and a server profile drops one.
        let mut server = sample();
        server.file = Some("/tmp/x.db".into());
        assert_eq!(server.normalized().unwrap().file, None);
        let json = serde_json::to_value(sqlite(Some("/a.db")).unwrap()).unwrap();
        assert_eq!(json["engine"], "sqlite");
    }

    #[test]
    fn wire_format_is_stable() {
        let json = serde_json::to_value(sample().normalized().unwrap()).unwrap();
        assert_eq!(json["engine"], "postgres");
        assert_eq!(json["tls"], "prefer");
        assert_eq!(json["readOnly"], false);
        let tls: TlsMode = serde_json::from_str("\"verify-full\"").unwrap();
        assert_eq!(tls, TlsMode::VerifyFull);
    }

    #[test]
    fn an_ssh_tunnel_is_checked_and_never_reads_as_an_option() {
        let with = |ssh: serde_json::Value| {
            let mut p = sample();
            p.ssh = Some(serde_json::from_value(ssh).unwrap());
            p.normalized()
        };
        let ok = with(serde_json::json!({ "host": " bastion ", "user": " me ", "identityFile": " ~/.ssh/id_ed25519 " })).unwrap();
        let ssh = ok.ssh.unwrap();
        assert_eq!(
            (
                ssh.host.as_str(),
                ssh.user.as_deref(),
                ssh.identity_file.as_deref()
            ),
            ("bastion", Some("me"), Some("~/.ssh/id_ed25519"))
        );
        // No host: no tunnel.
        assert_eq!(with(serde_json::json!({ "host": "  " })).unwrap().ssh, None);
        for bad in [
            serde_json::json!({ "host": "-oProxyCommand=touch /tmp/x" }),
            serde_json::json!({ "host": "two words" }),
            serde_json::json!({ "host": "h", "user": "-l" }),
            serde_json::json!({ "host": "h", "user": "me@h" }),
            serde_json::json!({ "host": "h", "identityFile": "id_rsa" }),
            serde_json::json!({ "host": "h", "identityFile": "-F/x" }),
            serde_json::json!({ "host": "h", "port": 0 }),
        ] {
            assert!(with(bad.clone()).is_err(), "{bad}");
        }
        // Checking the certificate's name cannot work through a tunnel.
        let mut p = sample();
        p.tls = TlsMode::VerifyFull;
        p.ssh = Some(SshTunnel {
            host: "bastion".into(),
            ..Default::default()
        });
        assert!(p.clone().normalized().is_err());
        p.engine = Engine::Sqlserver;
        p.port = 1433;
        assert!(p.normalized().is_ok());
        // A file has no tunnel.
        let lite: ConnectionProfile = serde_json::from_value(serde_json::json!({
            "name": "f", "engine": "sqlite", "file": "/tmp/x.db", "ssh": { "host": "bastion" }
        }))
        .unwrap();
        assert_eq!(lite.normalized().unwrap().ssh, None);
    }
}
