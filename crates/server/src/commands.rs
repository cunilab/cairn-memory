//! What `cairn up` runs on the computer of the server. Each prints one line of JSON.

use cairn_store::backup::{Backups, Kind};
use cairn_store::v2::{Asker, Link, Passwords, V2};
use cairn_store::{Store, StoreError};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

pub const COMMANDS: [&str; 6] = [
    "start-link",
    "key",
    "try",
    "backup",
    "load-backup",
    "back-to-0.1",
];

/// `words` is the command with its options, without those for the database.
pub async fn run(words: &[&str], url: &str, schema: &str) -> Result<Value, String> {
    if let ["backup", "--nightly"] = words {
        let store = patient(url, schema).await;
        backups(&store, url)?.nightly().await;
    }
    let store = Store::connect(url, schema).await.map_err(text)?;
    match words {
        ["start-link"] => link(&store, Link::FirstAccount).await,
        ["start-link", "--new-password"] => link(&store, Link::NewPassword).await,
        ["key", name] => {
            let key = store.key_of_this_computer(name).await.map_err(text)?;
            Ok(json!({"key": key}))
        }
        ["try"] => {
            let admin = store.administrator().await.map_err(text)?;
            let asker = Asker {
                account: admin.ok_or("there is no account yet")?,
                device: None,
                app: false,
                at: Default::default(),
            };
            let v2 = V2::open(&store, url, &Passwords::from_env()).await;
            let works = v2.map_err(text)?.try_it(&asker).await.map_err(text)?;
            Ok(json!({"works": works}))
        }
        ["backup"] => Ok(json!(backups(&store, url)?.make(Kind::Now).await?)),
        ["load-backup", file] => {
            let before = Backups::new(&store, url, Path::new(".").into(), None)
                .load(Path::new(file))
                .await?;
            Ok(json!({"before": before}))
        }
        // While no server runs.
        ["back-to-0.1"] => Ok(json!(store.move_back().await.map_err(text)?)),
        _ => Err(format!("unknown command {words:?}")),
    }
}

async fn link(store: &Store, link: Link) -> Result<Value, String> {
    let secret = store.start_link(link).await.map_err(text)?;
    Ok(json!({"secret": secret}))
}

fn backups(store: &Store, url: &str) -> Result<Backups, String> {
    Backups::from_env(store, url).ok_or_else(|| "CAIRN_BACKUPS names no folder".to_owned())
}

/// The database may start later than this program.
async fn patient(url: &str, schema: &str) -> Store {
    loop {
        match Store::connect(url, schema).await {
            Ok(store) => return store,
            Err(error) => {
                eprintln!("waiting for the database: {error}");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

fn text(error: StoreError) -> String {
    error.to_string()
}

/// A server on this computer answers.
pub fn answers(port: u16) -> bool {
    let time = Some(Duration::from_secs(4));
    let asked = || -> std::io::Result<bool> {
        let mut server = TcpStream::connect(("127.0.0.1", port))?;
        server.set_read_timeout(time)?;
        server.write_all(b"GET /cairn-memory/health HTTP/1.0\r\nhost: localhost\r\n\r\n")?;
        let mut line = [0; 12];
        server.read_exact(&mut line)?;
        Ok(line.ends_with(b" 200"))
    };
    asked().unwrap_or(false)
}
