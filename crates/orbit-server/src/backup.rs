//! Produce a PostgreSQL custom archive before serving the download.

use anyhow::{Context, ensure};
use percent_encoding::percent_decode_str;
use reqwest::Url;
use std::{env, path::PathBuf, process::Stdio};
use tokio::{fs::File, process::Command, sync::Mutex};
use uuid::Uuid;

pub struct Backup {
    database_url: String,
    compose_file: Option<PathBuf>,
    pub tenant: Uuid,
    running: Mutex<()>,
}

impl Backup {
    pub fn new(database_url: String, tenant: Uuid) -> Self {
        let compose_file = env::var_os("ORBIT_BACKUP_COMPOSE_FILE")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_file());
        Self {
            database_url,
            compose_file,
            tenant,
            running: Mutex::new(()),
        }
    }

    fn command(&self) -> anyhow::Result<Command> {
        let mut url = Url::parse(&self.database_url).map_err(|_| anyhow::anyhow!("invalid database URL"))?;
        // Use Compose only for the local database service on its published port.
        // Capture the configured database name so alternate databases are never confused.
        let dbname = url.path().trim_start_matches('/');
        let compose_database = matches!(url.scheme(), "postgres" | "postgresql")
            && url.host_str() == Some("127.0.0.1")
            && url.port() == Some(54329)
            && !dbname.is_empty()
            && dbname.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && url.username() == "orbit"
            && url.query().is_none();
        let mut command = if let Some(compose) = self.compose_file.as_ref().filter(|_| compose_database) {
            let mut docker = Command::new("docker");
            docker
                .arg("compose")
                .arg("-f")
                .arg(compose)
                .args(["exec", "-T", "postgres", "pg_dump", "--username=orbit"])
                .arg(format!("--dbname={dbname}"));
            docker
        } else {
            let mut native = Command::new("pg_dump");
            let mut password = url
                .password()
                .map(|password| {
                    percent_decode_str(password)
                        .decode_utf8()
                        .map(|password| password.into_owned())
                })
                .transpose()
                .context("invalid database password encoding")?;
            // Keep the password out of the child command line.
            url.set_password(None)
                .map_err(|_| anyhow::anyhow!("invalid database URL"))?;
            if url.query().is_some() {
                let parameters: Vec<_> = url.query_pairs().into_owned().collect();
                url.set_query(None);
                for (key, value) in parameters {
                    if key == "password" {
                        password = Some(value);
                    } else {
                        url.query_pairs_mut().append_pair(&key, &value);
                    }
                }
            }
            if let Some(password) = password {
                native.env("PGPASSWORD", password);
            }
            native.arg("--dbname").arg(url.as_str());
            native
        };
        command.args([
            "--format=custom",
            "--no-password",
            "--exclude-table-data=public.orbit_write_pause",
            "--exclude-table-data=public.orbit_owner_*",
        ]);
        Ok(command)
    }

    /// Return a finished archive and its size so a failed pg_dump never appears as a valid download.
    pub async fn dump(&self) -> anyhow::Result<Option<(File, u64)>> {
        let Ok(_permit) = self.running.try_lock() else {
            return Ok(None);
        };
        let temp = tempfile::tempfile().context("create private backup file")?;
        let status = self
            .command()?
            .stdin(Stdio::null())
            .stdout(Stdio::from(temp.try_clone()?))
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status()
            .await
            .context("launch PostgreSQL backup command")?;
        ensure!(status.success(), "PostgreSQL backup command failed ({status})");
        let bytes = temp.metadata()?.len();
        ensure!(bytes > 0, "PostgreSQL backup command returned an empty archive");
        // The child advances the offset on the shared file description.
        use std::io::{Seek, SeekFrom};
        let mut temp = temp;
        temp.seek(SeekFrom::Start(0))?;
        Ok(Some((File::from_std(temp), bytes)))
    }
}
