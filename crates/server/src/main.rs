use cairn_server::{AppState, LocalEmbeddings, router, worker};
use cairn_store::v2::{Passwords, V2};
use cairn_store::{Store, StoreError};
use std::env;
use std::net::SocketAddr;
use std::process;

/// The production schema. `--schema` (or `CAIRN_SCHEMA`) picks another one in the same database,
/// which is how the smoke scripts share one disposable database.
const DEFAULT_SCHEMA: &str = "cairn";

#[tokio::main]
async fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("cairn-server {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let bind = option_value(&args, "--bind").unwrap_or_else(|| "127.0.0.1:3111".to_owned());
    let address: SocketAddr = bind.parse().unwrap_or_else(|error| {
        eprintln!("invalid --bind value {bind}: {error}");
        process::exit(2);
    });
    let database_url = option_value(&args, "--database-url")
        .or_else(|| env::var("CAIRN_DATABASE_URL").ok())
        .unwrap_or_else(|| {
            eprintln!("missing --database-url <url> or CAIRN_DATABASE_URL");
            eprintln!(
                "Usage: cairn-server --database-url <postgres-url> [--bind 127.0.0.1:3111] [--schema cairn] [--embedding-model-dir <path>]"
            );
            process::exit(2);
        });
    let model_dir = option_value(&args, "--embedding-model-dir")
        .or_else(|| env::var("CAIRN_EMBEDDING_MODEL_DIR").ok());
    let model = model_dir.map(|path| {
        tokio::task::spawn_blocking(move || LocalEmbeddings::load(std::path::Path::new(&path)))
    });
    let schema = option_value(&args, "--schema")
        .or_else(|| env::var("CAIRN_SCHEMA").ok())
        .unwrap_or_else(|| DEFAULT_SCHEMA.to_owned());
    let store = Store::open(&database_url, &schema)
        .await
        .unwrap_or_else(|error| {
            eprintln!("failed to open Cairn PostgreSQL storage: {error}");
            process::exit(1);
        });
    if args.iter().any(|arg| arg == "--back-to-0.1") {
        // For `cairn up --back-to-0.1`, while no server runs. One line of JSON says what it did.
        match store.move_back().await {
            Ok(done) => println!("{}", serde_json::json!(done)),
            Err(error) => {
                eprintln!("nothing changed, 0.1 can't take over the memories: {error}");
                process::exit(1);
            }
        }
        return;
    }
    // 0.2.0 is built step by step on `main`. Nothing of it is reached without this switch.
    let v2 = match env::var("CAIRN_V2").as_deref() {
        Ok("1") => Some(
            open_v2(&store, &database_url)
                .await
                .unwrap_or_else(|error| {
                    eprintln!("failed to open the storage of Cairn 0.2.0: {error}");
                    process::exit(1);
                }),
        ),
        _ => None,
    };
    let embeddings = match model {
        Some(model) => match model.await {
            Ok(Ok(model)) => Some(model),
            _ => {
                eprintln!("local embedding model unavailable; using lexical/entity/link recall");
                None
            }
        },
        None => None,
    };
    // The address agents are given (`cairn setup <url>`); without it the console shows the
    // address it was reached on.
    let mut state = AppState::new(store, embeddings)
        .with_v2(v2)
        .with_public_url(env::var("CAIRN_PUBLIC_URL").ok());
    state.debug_scores = env::var("CAIRN_DEBUG_SCORES").as_deref() == Ok("1");
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .unwrap_or_else(|error| {
            eprintln!("failed to bind {address}: {error}");
            process::exit(1);
        });
    worker::spawn(&state);
    worker::spawn_v2(&state);
    println!("Cairn REST server listening on http://{address}");
    if let Err(error) = axum::serve(listener, router(state)).await {
        eprintln!("Cairn server stopped: {error}");
        process::exit(1);
    }
}

async fn open_v2(store: &Store, database_url: &str) -> Result<V2, StoreError> {
    store.migrate_v2().await?;
    let moved = store.move_from_old().await?;
    if moved.memories > 0 {
        println!(
            "copied {} memories of 0.1, with {} open pairs and {} works that go on",
            moved.memories, moved.pairs, moved.works
        );
    }
    if moved.changed > 0 {
        println!("took over {} changes that were made in 0.1", moved.changed);
    }
    let passwords = Passwords {
        app: env::var("CAIRN_APP_DB_PASSWORD").ok(),
        jobs: env::var("CAIRN_JOBS_DB_PASSWORD").ok(),
    };
    V2::open(store, database_url, &passwords).await
}

fn option_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1))
        .cloned()
}
