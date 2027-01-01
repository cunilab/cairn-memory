//! Files that hang on memories: they come in parts, lie once, go out only to those who may read the memory, and
//! come back when the disk lost them.

mod common;

use axum::body::{Body, to_bytes};
use axum::http::Request;
use cairn_store::files::{Files, Room};
use common::v2::{Who, World, world};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tower::ServiceExt;

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// How much is free, in GB of 100.
type Free = Arc<AtomicU64>;

struct Shelf {
    w: World,
    folder: Folder,
    free: Free,
}

impl Shelf {
    async fn new(name: &str) -> Option<Self> {
        let path = std::env::temp_dir().join(format!("cairn-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        let mut shelf = Self {
            w: world().await?,
            folder: Folder(path),
            free: Arc::new(AtomicU64::new(50)),
        };
        shelf.start();
        Some(shelf)
    }

    fn here(&self) -> PathBuf {
        self.folder.0.join("here")
    }

    fn second(&self) -> PathBuf {
        self.folder.0.join("second")
    }

    fn files(&self) -> Files {
        let free = self.free.clone();
        Files::new(&self.w.app.db.store, self.here(), Some(self.second())).with_room(move |_| {
            let gb = 1_000_000_000;
            Some(Room {
                free: free.load(Ordering::Relaxed) * gb,
                all: 100 * gb,
            })
        })
    }

    /// Also again: what it had in its head is gone then.
    fn start(&mut self) {
        self.w.app.state.files = Some(self.files());
        self.w.app.router = cairn_server::router(self.w.app.state.clone());
    }

    async fn raw(
        &self,
        who: &Who,
        method: &str,
        path: &str,
        body: &[u8],
        range: Option<&str>,
    ) -> (u16, Vec<u8>) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/cairn-memory/v2/memories/{path}"))
            .header("authorization", format!("Bearer {}", who.token));
        if let Some(at) = &who.at {
            request = request.header("cairn-at", at.to_string());
        }
        if let Some(range) = range {
            request = request.header("range", range);
        }
        let request = request.body(Body::from(body.to_vec())).unwrap();
        let response = self.w.app.router.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        (
            status,
            to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .into(),
        )
    }

    /// One part. Gives the status, and `have` with `next` or the code of the error.
    async fn part(
        &self,
        who: &Who,
        code: &str,
        from: usize,
        of: usize,
        part: &[u8],
    ) -> (u16, Value) {
        let path = format!("{code}/files/1?from={from}&of={of}");
        let (status, reply) = self.raw(who, "POST", &path, part, None).await;
        (status, serde_json::from_slice(&reply).unwrap())
    }

    async fn send(&self, who: &Who, code: &str, bytes: &[u8]) {
        assert_eq!(
            self.part(who, code, 0, bytes.len(), bytes).await,
            (200, json!({"have": true, "next": bytes.len()}))
        );
    }

    async fn opens(&self, who: &Who, code: &str) -> (u16, Vec<u8>) {
        self.raw(who, "GET", &format!("{code}/files/1"), b"", None)
            .await
    }

    /// Saves a memory with one file, and gives its code and how the file stands.
    async fn keep(&self, who: &Who, answer: &str, bytes: &[u8], more: Value) -> (String, String) {
        let mut save =
            json!({"answer": answer, "topic": "Invoices", "files": [file("Invoice.pdf", bytes)]});
        for (key, value) in more.as_object().unwrap() {
            match key.strip_prefix("file.") {
                Some(key) => save["files"][0][key] = value.clone(),
                None => save[key] = value.clone(),
            }
        }
        let saved = self.w.app.v2(who, "POST", "memories", save).await;
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        (text(&saved["code"]), text(&saved["files"][0]["state"]))
    }

    fn on_disk(&self, folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().is_file())
            .map(|entry| entry.file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn file(name: &str, bytes: &[u8]) -> Value {
    // Size and kind are only what somebody said. The server measures them.
    json!({"name": name, "hash": hash(bytes), "size": 7, "kind": "text/plain"})
}

fn pdf(pages: usize) -> Vec<u8> {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    bytes.extend((0..pages * 1000).map(|n| (n * 31 % 251) as u8));
    bytes
}

/// Alone with an agent, in no project.
fn alone(who: &Who, session: &str) -> Who {
    let token = who.token.clone();
    Who::agent(&token, json!({"session": session, "agent": "hermes"}))
}

#[tokio::test]
async fn a_file_comes_in_parts_and_lies_there_once() {
    let Some(mut s) = Shelf::new("parts").await else {
        return;
    };
    let (ann, bob) = (s.w.ann.clone(), s.w.bob.clone());
    let bytes = pdf(300);
    let (code, state) = s
        .keep(
            &ann,
            "Invoice for the hosting, 12 pages.",
            &bytes,
            json!({"file.path": "docs/Invoice.pdf", "file.commit": "abc"}),
        )
        .await;
    assert_eq!(state, "on_its_way");

    // The memory counts at once. The file can't be opened yet, and it says where it is.
    let found =
        s.w.app
            .v2(
                &bob,
                "POST",
                "memories/search",
                json!({"query": "hosting invoice"}),
            )
            .await;
    assert_eq!(
        found["items"][0]["marks"],
        json!(["file Invoice.pdf still on laptop"])
    );
    let (status, _) = s.opens(&bob, &code).await;
    assert_eq!(status, 409);

    // Nobody else sends it, and a part in the wrong place changes nothing.
    assert_eq!(s.part(&bob, &code, 0, bytes.len(), &bytes).await.0, 404);
    assert_eq!(
        s.part(&ann, &code, 0, bytes.len(), &bytes[..100_000])
            .await
            .1,
        json!({"have": false, "next": 100_000})
    );
    assert_eq!(
        s.part(&ann, &code, 50, bytes.len(), &bytes[50..70]).await.1["next"],
        100_000
    );
    assert_eq!(
        s.part(&ann, &code, 0, bytes.len(), b"").await.1["next"],
        100_000
    );
    // The server was started again in between.
    s.start();
    assert_eq!(
        s.part(&ann, &code, 100_000, bytes.len(), &bytes[100_000..200_000])
            .await
            .1["next"],
        200_000
    );
    assert_eq!(
        s.part(&ann, &code, 200_000, bytes.len(), &bytes[200_000..])
            .await
            .1["have"],
        true
    );
    assert_eq!(
        s.part(&ann, &code, 0, bytes.len(), &bytes).await.1["have"],
        true
    );

    assert_eq!(s.opens(&bob, &code).await, (200, bytes.clone()));
    let rest = s
        .raw(
            &bob,
            "GET",
            &format!("{code}/files/1"),
            b"",
            Some("bytes=299000-"),
        )
        .await;
    assert_eq!(rest, (206, bytes[299_000..].to_vec()));
    let memory =
        s.w.app
            .v2(&bob, "GET", &format!("memories/{code}"), json!(null))
            .await;
    let one = &memory["files"][0];
    assert_eq!(
        (&one["size"], &one["kind"], &one["state"]),
        (
            &json!(bytes.len()),
            &json!("application/pdf"),
            &json!("here")
        )
    );
    let found =
        s.w.app
            .v2(
                &bob,
                "POST",
                "memories/search",
                json!({"query": "where is invoice.pdf"}),
            )
            .await;
    assert_eq!(
        found["items"][0]["marks"],
        json!(["file Invoice.pdf 300 KB"])
    );

    // The same file in a mail of Ann: nothing is sent, and nothing lies there twice. Bob could open it too.
    let mail = alone(&ann, "mail-1");
    let (mailed, state) = s
        .keep(&mail, "The invoice as Budi sent it.", &bytes, json!({}))
        .await;
    assert_eq!(state, "here");
    assert_eq!(s.opens(&mail, &mailed).await.0, 200);
    assert_eq!(s.opens(&bob, &mailed).await.0, 404);
    assert_eq!(s.on_disk(&s.here()), [hash(&bytes)]);

    // Whoever only knows the hash of a file gets the same answer as for one that nobody has.
    let private = pdf(2);
    let (secret, _) = s
        .keep(&mail, "The contract of Ann.", &private, json!({}))
        .await;
    s.send(&mail, &secret, &private).await;
    let bobs = alone(&bob, "chat-1");
    let known = s
        .keep(&bobs, "Something that I read about.", &private, json!({}))
        .await;
    let unknown = s.keep(&bobs, "Something else.", &pdf(3), json!({})).await;
    assert_eq!(
        (known.1.as_str(), unknown.1.as_str()),
        ("on_its_way", "on_its_way")
    );
    for code in [&known.0, &unknown.0] {
        assert_eq!(s.opens(&bobs, code).await.0, 409);
        assert_eq!(
            s.part(&bobs, code, 0, 2009, b"").await.1,
            json!({"have": false, "next": 0})
        );
    }

    // Two saves before the first file has come: it is sent once.
    let twice = pdf(5);
    let (first, _) = s.keep(&mail, "The offer.", &twice, json!({})).await;
    let (second, _) = s
        .keep(&mail, "The offer again, signed.", &twice, json!({}))
        .await;
    s.send(&mail, &first, &twice).await;
    assert_eq!(
        s.part(&mail, &second, 0, twice.len(), b"").await.1["have"],
        true
    );
    s.w.app.finish().await;
}

#[tokio::test]
async fn other_bytes_than_the_hash_says_never_count() {
    let Some(s) = Shelf::new("wrong").await else {
        return;
    };
    let (ann, bytes) = (s.w.ann.clone(), pdf(3));
    let (code, _) = s
        .keep(&ann, "The invoice.", &bytes, json!({"file.path": "a.pdf"}))
        .await;
    let mut wrong = bytes.clone();
    wrong[2000] ^= 1;
    assert_eq!(
        s.part(&ann, &code, 0, wrong.len(), &wrong).await,
        (200, json!({"have": false, "next": 0}))
    );
    assert_eq!(s.opens(&ann, &code).await.0, 409);
    assert!(s.on_disk(&s.here()).is_empty());
    s.send(&ann, &code, &bytes).await;
    // An empty file is a file too.
    let (empty, _) = s
        .keep(&ann, "The empty one.", b"", json!({"file.path": "b.txt"}))
        .await;
    s.send(&ann, &empty, b"").await;
    assert_eq!(s.opens(&ann, &empty).await, (200, Vec::new()));
    s.w.app.finish().await;
}

#[tokio::test]
async fn a_full_disk_takes_memories_and_no_files() {
    let Some(s) = Shelf::new("full").await else {
        return;
    };
    let (ann, bytes) = (s.w.ann.clone(), pdf(3));
    s.free.store(9, Ordering::Relaxed);
    let (code, state) = s
        .keep(&ann, "The invoice.", &bytes, json!({"file.path": "a.pdf"}))
        .await;
    assert_eq!(state, "on_its_way");
    let (status, reply) = s.part(&ann, &code, 0, bytes.len(), &bytes).await;
    assert_eq!((status, &reply["code"]), (507, &json!("no_room")));
    s.free.store(11, Ordering::Relaxed);
    s.send(&ann, &code, &bytes).await;
    s.w.app.finish().await;
}

#[tokio::test]
async fn a_private_file_reaches_a_project_only_with_the_persons_words() {
    let Some(s) = Shelf::new("places").await else {
        return;
    };
    let (app, ann, bob) = (&s.w.app, s.w.ann.clone(), s.w.bob.clone());
    let space = async |code: &str| {
        app.v2(&ann, "GET", &format!("memories/{code}"), json!(null))
            .await["space"]
            .clone()
    };

    // From anywhere on the computer: only Ann gets it, in this project.
    let (mine, _) = s
        .keep(&ann, "The scan of the contract.", &pdf(1), json!({}))
        .await;
    assert_eq!(space(&mine).await, "me");
    assert_eq!(
        app.v2_send(&bob, "GET", &format!("memories/{mine}"), json!(null))
            .await
            .0,
        404
    );
    // From the repository, or named by her: everybody in the project.
    let (ours, _) = s
        .keep(&ann, "The logo.", &pdf(2), json!({"file.path": "logo.pdf"}))
        .await;
    assert_eq!(space(&ours).await, "project");
    app.says(&ann, "please keep Price list.pdf for the shop")
        .await;
    let (named, _) = s
        .keep(
            &ann,
            "The prices of 2027.",
            &pdf(3),
            json!({"file.name": "Price list.pdf"}),
        )
        .await;
    assert_eq!(space(&named).await, "project");

    // The agent alone can't share one, also not with a copy of it in the folder of the project.
    let save = |answer: &str, more: Value| {
        let mut save = json!({"answer": answer, "topic": "Invoices", "space": "project", "files": [file("scan.pdf", &pdf(1))]});
        save.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        save
    };
    assert_eq!(
        app.refused(&ann, "POST", "memories", save("The contract.", json!({})))
            .await,
        "needs_person"
    );
    let mut copied = save("The contract.", json!({}));
    copied["files"][0]["path"] = json!("tmp/scan.pdf");
    assert_eq!(
        app.refused(&ann, "POST", "memories", copied).await,
        "needs_person"
    );
    app.says(&ann, "ok, use the contract in this project").await;
    let said = save(
        "The contract.",
        json!({"said": "use the contract in this project"}),
    );
    let shared = app.v2(&ann, "POST", "memories", said).await;
    assert_eq!(space(shared["code"].as_str().unwrap()).await, "project");

    // A lesson that would travel stays where its file is.
    let general = json!({"answer": "sqlx needs a cache before it is built.", "topic": "sqlx", "about": "sqlx", "general": true,
                         "files": [file("log.txt", b"log")]});
    let kept = app.v2(&ann, "POST", "memories", general).await;
    assert_eq!(kept["kept_here"], "it has a file");

    // The same words again: the same file is no second memory, and another one wants other words.
    let again = app
        .v2(
            &ann,
            "POST",
            "memories",
            json!({"answer": "The logo.", "topic": "Invoices", "space": "project", "files": [
        {"name": "logo.pdf", "hash": hash(&pdf(2)), "size": 1, "kind": "x", "path": "logo.pdf"}]}),
        )
        .await;
    assert_eq!(
        (&again["same"], &again["code"]),
        (&json!(true), &json!(ours))
    );
    let other = json!({"answer": "The logo.", "topic": "Invoices", "space": "project", "files": [
        {"name": "logo.pdf", "hash": hash(&pdf(9)), "size": 1, "kind": "x", "path": "logo.pdf"}]});
    assert_eq!(
        app.refused(&ann, "POST", "memories", other).await,
        "validation"
    );
    s.w.app.finish().await;
}

/// Somebody sends a file into a group. The owner of the agent finds it from everywhere, and the others only there.
#[tokio::test]
async fn a_file_from_a_group_is_for_the_group_and_for_the_owner_of_the_agent() {
    let Some(s) = Shelf::new("group").await else {
        return;
    };
    let ann = s.w.ann.clone();
    let group = Who::agent(
        &ann.token,
        json!({
            "session": "group-1", "agent": "hermes",
            "place": {"kind": "chat", "id": "a1b2a1b2a1b2a1b2", "owner": false, "speaker": "c3d4c3d4c3d4c3d4", "audience": "many"}
        }),
    );
    let bytes = pdf(4);
    let (code, _) = s
        .keep(
            &group,
            "The plan of the house that Budi sent.",
            &bytes,
            json!({}),
        )
        .await;
    s.send(&group, &code, &bytes).await;
    assert_eq!(s.opens(&group, &code).await.0, 200);
    let home = alone(&ann, "home");
    assert_eq!(s.opens(&home, &code).await.0, 200);
    let found =
        s.w.app
            .v2(
                &home,
                "POST",
                "memories/search",
                json!({"query": "plan of the house", "projects": ["all"]}),
            )
            .await;
    assert_eq!(found["items"][0]["code"], json!(code));
    for (who, session) in [(&s.w.bob, "home"), (&s.w.bob, "chat")] {
        assert_eq!(s.opens(&alone(who, session), &code).await.0, 404);
    }
    // In another group nobody gets it, whoever owns the agent.
    let elsewhere = group.with(json!({"session": "group-2", "place": {"kind": "chat", "id": "e5f6e5f6e5f6e5f6", "owner": true, "audience": "many"}}));
    assert_eq!(s.opens(&elsewhere, &code).await.0, 404);
    s.w.app.finish().await;
}

#[tokio::test]
async fn a_lost_file_comes_back_from_the_second_place_or_from_a_computer() {
    let Some(s) = Shelf::new("lost").await else {
        return;
    };
    let (ann, bob, bytes) = (s.w.ann.clone(), s.w.bob.clone(), pdf(6));
    let (code, _) = s
        .keep(&ann, "The invoice.", &bytes, json!({"file.path": "a.pdf"}))
        .await;
    s.send(&ann, &code, &bytes).await;
    let (files, name) = (s.files(), hash(&bytes));
    let done = files.tend().await.unwrap();
    assert_eq!(
        (
            done.files,
            done.read,
            done.repaired,
            done.lost,
            done.second.as_deref()
        ),
        (1, 1, 0, 0, Some("ok"))
    );
    assert_eq!(std::fs::read(s.second().join(&name)).unwrap(), bytes);

    // Gone: the next one who opens it doesn't notice. One wrong bit: the night finds it.
    std::fs::remove_file(s.here().join(&name)).unwrap();
    assert_eq!(s.opens(&bob, &code).await, (200, bytes.clone()));
    let mut damaged = bytes.clone();
    damaged[3000] ^= 4;
    std::fs::write(s.here().join(&name), &damaged).unwrap();
    assert_eq!(files.tend().await.unwrap().repaired, 1);
    assert_eq!(s.opens(&bob, &code).await, (200, bytes.clone()));
    std::fs::write(s.second().join(&name), &damaged).unwrap();
    files.tend().await.unwrap();
    assert_eq!(std::fs::read(s.second().join(&name)).unwrap(), bytes);

    // Gone in both places. Bob opened it once, so his computer still has it, and it sends it again.
    for folder in [s.here(), s.second()] {
        std::fs::remove_file(folder.join(&name)).unwrap();
    }
    let (status, reply) = s.opens(&ann, &code).await;
    assert_eq!(
        (
            status,
            serde_json::from_slice::<Value>(&reply).unwrap()["code"].clone()
        ),
        (409, json!("not_here"))
    );
    assert_eq!(files.tend().await.unwrap().lost, 1);
    let ask = json!({"hashes": [name, hash(b"another one")]});
    let lost = s.w.app.v2(&bob, "POST", "files/lost", ask.clone()).await;
    assert_eq!(lost, json!([{"code": code, "n": 1, "hash": name}]));
    assert_eq!(
        s.part(&bob, &code, 0, bytes.len(), &damaged).await.1["next"],
        0
    );
    s.send(&bob, &code, &bytes).await;
    assert_eq!(s.opens(&ann, &code).await, (200, bytes));
    assert_eq!(s.w.app.v2(&bob, "POST", "files/lost", ask).await, json!([]));
    // The page Fixes knows each of it once, without the name of the file.
    let page =
        s.w.app
            .v2(&s.w.ann_app, "GET", "repairs", Value::Null)
            .await;
    let page: Vec<_> = page
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["did"].as_str().unwrap())
        .collect();
    let back = "A file was missing or damaged. Taken from the second place";
    assert_eq!(
        page,
        [
            "A file was missing. A computer that still had it sent it again",
            "A file was missing or damaged, and not in a second place. A computer that still has it sends it",
            back,
            back,
        ]
    );
    s.w.app.finish().await;
}

#[tokio::test]
async fn a_blanked_file_is_gone_with_its_copies_and_stays_known() {
    let Some(s) = Shelf::new("blank").await else {
        return;
    };
    let (app, ann, bytes) = (&s.w.app, s.w.ann.clone(), pdf(2));
    let (code, _) = s
        .keep(&ann, "The passport.", &bytes, json!({"file.path": "a.pdf"}))
        .await;
    s.send(&ann, &code, &bytes).await;
    s.files().tend().await.unwrap();
    let path = format!("memories/{code}/files/1/blank");
    // Only a person in the app, and only one who may blank words there.
    assert_eq!(
        app.refused(&ann, "POST", &path, json!({})).await,
        "not_found"
    );
    app.v2(&s.w.ann_app, "POST", &path, json!({})).await;
    assert!(s.on_disk(&s.here()).is_empty());
    assert_eq!(s.on_disk(&s.second()).len(), 1);
    s.files().tend().await.unwrap();
    assert!(s.on_disk(&s.second()).is_empty());
    assert_eq!(s.opens(&ann, &code).await.0, 404);
    let memory = app
        .v2(&ann, "GET", &format!("memories/{code}"), json!(null))
        .await;
    assert_eq!(
        (&memory["files"][0]["name"], &memory["files"][0]["state"]),
        (&json!("Invoice.pdf"), &json!("blanked"))
    );
    s.w.app.finish().await;
}
