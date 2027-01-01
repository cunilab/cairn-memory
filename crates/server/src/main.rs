use cairn_server::{AppState, LocalEmbeddings, commands, router, worker};
use cairn_store::backup::Backups;
use cairn_store::files::Files;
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
    if args.first().is_some_and(|arg| arg == "health") {
        // For Docker, in an image that needs no other program to ask.
        let port = option_value(&args, "--port").and_then(|port| port.parse().ok());
        process::exit(i32::from(!commands::answers(port.unwrap_or(3111))));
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
    let schema = option_value(&args, "--schema")
        .or_else(|| env::var("CAIRN_SCHEMA").ok())
        .unwrap_or_else(|| DEFAULT_SCHEMA.to_owned());
    if let Some(command) = args
        .first()
        .filter(|arg| commands::COMMANDS.contains(&arg.as_str()))
    {
        let mut words = vec![command.as_str()];
        let mut rest = args[1..].iter();
        while let Some(word) = rest.next() {
            match word.as_str() {
                "--database-url" | "--schema" => drop(rest.next()),
                word => words.push(word),
            }
        }
        match commands::run(&words, &database_url, &schema).await {
            Ok(done) => println!("{done}"),
            Err(problem) => {
                eprintln!("{problem}");
                process::exit(1);
            }
        }
        return;
    }
    let model_dir = option_value(&args, "--embedding-model-dir")
        .or_else(|| env::var("CAIRN_EMBEDDING_MODEL_DIR").ok());
    let model = model_dir.map(|path| {
        tokio::task::spawn_blocking(move || LocalEmbeddings::load(std::path::Path::new(&path)))
    });
    let store = Store::open(&database_url, &schema)
        .await
        .unwrap_or_else(|error| {
            eprintln!("failed to open Cairn PostgreSQL storage: {error}");
            process::exit(1);
        });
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
    let backups = Backups::from_env(&store, &database_url).filter(|_| v2.is_some());
    let mut state = AppState::new(store, embeddings)
        .with_v2(v2)
        .with_public_url(env::var("CAIRN_PUBLIC_URL").ok());
    state.backups = backups;
    state.files = Files::from_env(&state.store).filter(|_| state.v2.is_some());
    state.anybody_first = env::var("CAIRN_FIRST_ACCOUNT").as_deref() == Ok("anybody");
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
    let stop = state.stop.clone();
    let asked_to_stop = async {
        stop.notified().await;
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    };
    tokio::select! {
        served = axum::serve(listener, router(state)) => {
            if let Err(error) = served {
                eprintln!("Cairn server stopped: {error}");
                process::exit(1);
            }
        }
        () = asked_to_stop => println!("a backup was loaded, starting again"),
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
    V2::open(store, database_url, &Passwords::from_env()).await
}

fn option_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1))
        .cloned()
}
