//! The containers, as a file for Docker Compose. Everything in it is written again by each `cairn up`.

use super::settings::Settings;
use crate::update::VERSION;
use serde_json::{Value, json};

const DATABASE: &str = "pgvector/pgvector:1.0.0-pg17";
const CADDY: &str = "caddy:2.11.9-alpine";
pub const SERVER: &str = "ghcr.io/cunilab/cairn-memory-server";
pub const WEB: &str = "ghcr.io/cunilab/cairn-memory-web";

/// Exact versions, never `latest`.
pub struct Images {
    pub server: String,
    pub web: String,
}

impl Images {
    /// Only a debug build can be told to use others: an installed `cairn` never takes them from somewhere else.
    pub fn of_this_version() -> Self {
        let image = |name: &str, or: &str| {
            std::env::var(name)
                .ok()
                .filter(|it| cfg!(debug_assertions) && !it.is_empty())
                .unwrap_or_else(|| format!("{or}:v{VERSION}"))
        };
        Self {
            server: image("CAIRN_SERVER_IMAGE", SERVER),
            web: image("CAIRN_WEB_IMAGE", WEB),
        }
    }

    /// All that must be here before anything is stopped.
    pub fn all(&self, settings: &Settings) -> Vec<String> {
        let mut all = vec![self.server.clone(), self.web.clone()];
        if settings.get("CAIRN_BESIDE").is_none() && settings.get("CAIRN_DATABASE_URL").is_none() {
            all.push(DATABASE.to_owned());
        }
        if settings.get("CAIRN_DOMAIN").is_some() {
            all.push(CADDY.to_owned());
        }
        all
    }
}

/// A text as YAML, in which Compose puts no variable.
fn plain(text: &str) -> String {
    Value::from(text.replace('$', "$$")).to_string()
}

fn bind(source: &str, target: &str) -> String {
    format!(
        "      - {{ type: bind, source: {}, target: {target} }}\n",
        plain(source)
    )
}

/// The two programs of `cairn-server`: the one that answers, and the one that makes backups.
struct Server<'a> {
    settings: &'a Settings,
    image: &'a str,
    url: String,
    /// The folder on this computer with `backups` and `files`.
    folder: &'a str,
}

impl Server<'_> {
    fn image(&self) -> String {
        format!("    image: {}\n", plain(self.image))
    }

    /// Who owns what the container writes: the person who ran `cairn up`.
    fn user(&self) -> String {
        let user = self.settings.get("CAIRN_USER");
        let mut text = user.map_or(String::new(), |user| format!("    user: {}\n", plain(user)));
        if self.settings.get("CAIRN_SELINUX").is_some() {
            text += "    security_opt: [\"label=disable\"]\n";
        }
        text
    }

    fn environment(&self) -> String {
        let second = self.settings.get("CAIRN_BACKUP_TO").map(|_| "/second");
        let mut lines = vec![
            ("CAIRN_V2", json!("1")),
            ("CAIRN_DATABASE_URL", json!(self.url)),
            ("CAIRN_APP_DB_PASSWORD", json!("${CAIRN_APP_DB_PASSWORD}")),
            ("CAIRN_JOBS_DB_PASSWORD", json!("${CAIRN_JOBS_DB_PASSWORD}")),
            ("CAIRN_BACKUPS", json!("/backups")),
            ("CAIRN_FILES", json!("/files")),
            ("CAIRN_TIME_ZONE", json!("${CAIRN_TIME_ZONE}")),
        ];
        lines.extend(second.map(|folder| ("CAIRN_BACKUP_TO", json!(folder))));
        if self.settings.get("CAIRN_PUBLIC_URL").is_some() {
            lines.push(("CAIRN_PUBLIC_URL", json!("${CAIRN_PUBLIC_URL}")));
        }
        let lines = lines
            .iter()
            .map(|(name, value)| format!("      {name}: {value}\n"));
        format!("    environment:\n{}", lines.collect::<String>())
    }

    fn volumes(&self) -> String {
        let mut text = "    volumes:\n".to_owned();
        text += &bind(&format!("{}/backups", self.folder), "/backups");
        text += &bind(&format!("{}/files", self.folder), "/files");
        if let Some(second) = self.settings.get("CAIRN_BACKUP_TO") {
            text += &bind(second, "/second");
        }
        text
    }
}

const LIVES: &str = "    healthcheck:
      test: [\"CMD\", \"cairn-server\", \"health\"]
      interval: 5s
      timeout: 5s
      retries: 3
      start_period: 120s
";

const WEB_LIVES: &str = "    healthcheck:
      test: [\"CMD\", \"node\", \"-e\", \"fetch('http://127.0.0.1:3000/').then(r => process.exit(r.status < 500 ? 0 : 1), () => process.exit(1))\"]
      interval: 5s
      timeout: 5s
      retries: 3
      start_period: 120s
";

const LOGS: &str =
    "    logging: { driver: json-file, options: { max-size: 10m, max-file: \"3\" } }\n";

const HEAD: &str = "# Written by `cairn up`, again at each update. Your settings are in .env.\n";

/// All containers of a server that `cairn up` made.
pub fn own(settings: &Settings, images: &Images) -> String {
    let with_db = settings.get("CAIRN_DATABASE_URL").is_none();
    let server = Server {
        settings,
        image: &images.server,
        url: match with_db {
            true => "postgres://cairn:${POSTGRES_PASSWORD}@db:5432/cairn".to_owned(),
            false => "${CAIRN_DATABASE_URL}".to_owned(),
        },
        folder: ".",
    };
    let waits = if with_db {
        "    depends_on: { db: { condition: service_healthy } }\n"
    } else {
        // A database on this computer has this name inside a container.
        "    extra_hosts: [\"host.docker.internal:host-gateway\"]\n"
    };
    let always = format!("    restart: unless-stopped\n{LOGS}");
    let mut text = format!("{HEAD}name: cairn\nservices:\n");
    if with_db {
        text += &format!(
            "  db:
    image: {DATABASE}
{always}    shm_size: 256m
    environment:
      POSTGRES_USER: cairn
      POSTGRES_DB: cairn
      POSTGRES_PASSWORD: ${{POSTGRES_PASSWORD}}
    volumes: [\"db:/var/lib/postgresql/data\"]
    healthcheck:
      test: [\"CMD\", \"pg_isready\", \"-h\", \"127.0.0.1\", \"-U\", \"cairn\", \"-d\", \"cairn\"]
      interval: 2s
      timeout: 5s
      retries: 60
"
        );
    }
    text += &format!(
        "  server:\n{}{always}{}{waits}{}{}    ports: [\"127.0.0.1:${{CAIRN_PORT_SERVER}}:3111\"]\n{LIVES}",
        server.image(),
        server.user(),
        server.environment(),
        server.volumes(),
    );
    text += &format!(
        "  backup:\n{}{always}{}{waits}    command: [\"cairn-server\", \"backup\", \"--nightly\"]\n{}{}",
        server.image(),
        server.user(),
        server.environment(),
        server.volumes(),
    );
    text += &format!(
        "  web:
    image: {}
{always}    depends_on: {{ server: {{ condition: service_healthy }} }}
    environment:
      CAIRN_API_URL: http://server:3111
    ports: [\"127.0.0.1:${{CAIRN_PORT_APP}}:3000\"]
{WEB_LIVES}",
        plain(&images.web)
    );
    let domain = settings.get("CAIRN_DOMAIN").is_some();
    if domain {
        text += &format!(
            "  caddy:
    image: {CADDY}
{always}    depends_on: [server, web]
    ports: [\"80:80\", \"443:443\", \"443:443/udp\"]
    volumes:
{}      - \"caddy:/data\"
      - \"caddy-config:/config\"
",
            bind("./Caddyfile", "/etc/caddy/Caddyfile")
        );
    }
    let volumes = [("db", with_db), ("caddy", domain), ("caddy-config", domain)];
    let volumes: String = volumes
        .iter()
        .filter(|(_, here)| *here)
        .map(|(name, _)| format!("  {name}: {{}}\n"))
        .collect();
    if !volumes.is_empty() {
        text += &format!("volumes:\n{volumes}");
    }
    text
}

/// Beside the file of a server of 0.1, which stays as its owner wrote it: newer images for its two programs,
/// what 0.2.0 needs, and the backup.
pub fn beside(settings: &Settings, images: &Images, folder: &str, networks: &[String]) -> String {
    let server = Server {
        settings,
        image: &images.server,
        url: "${CAIRN_DATABASE_URL}".to_owned(),
        folder,
    };
    let name = |key: &str| plain(settings.get(key).unwrap_or_default());
    let mut text = format!("{HEAD}services:\n");
    text += &format!(
        "  {}:\n{}{}{}{}{LIVES}",
        name("CAIRN_BESIDE_SERVER"),
        server.image(),
        server.user(),
        server.environment(),
        server.volumes(),
    );
    if settings.get("CAIRN_BESIDE_WEB").is_some() {
        text += &format!(
            "  {}:\n    image: {}\n{WEB_LIVES}",
            name("CAIRN_BESIDE_WEB"),
            plain(&images.web)
        );
    }
    text += &format!(
        "  cairn-backup:\n{}    restart: unless-stopped\n{LOGS}{}    command: [\"cairn-server\", \"backup\", \"--nightly\"]\n{}{}",
        server.image(),
        server.user(),
        server.environment(),
        server.volumes(),
    );
    if !networks.is_empty() {
        text += &format!("    networks: {}\n", json!(networks));
    }
    text
}

/// The only door to the outside. It gets the certificate by itself.
pub fn caddyfile(domain: &str) -> String {
    format!(
        "{domain} {{
	encode zstd gzip
	handle_path /agent/* {{
		reverse_proxy server:3111
	}}
	handle {{
		reverse_proxy web:3000
	}}
}}
"
    )
}
