//! Files that an agent keeps: the real program on two computers, a real server, and a bad line between them.

mod common;

use common::Server;
use common::desk::{Claude, Desk, code};
use serde_json::json;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

fn bytes(size: usize) -> Vec<u8> {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut n = 7_u32;
    bytes.extend((0..size).map(|_| {
        n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (n >> 16) as u8
    }));
    bytes
}

/// A file somewhere else on the computer, such as the attachments of a mail program.
fn attachment(name: &str, body: &[u8]) -> PathBuf {
    let folder = common::temp_dir(&format!("attachments-{}", body.len()));
    let file = folder.join(name);
    std::fs::write(&file, body).unwrap();
    file
}

/// The path that `get --open` gives, in the line under the file.
fn opened(text: &str) -> PathBuf {
    let mut lines = text.lines().skip_while(|line| !line.starts_with("file: "));
    PathBuf::from(lines.nth(1).unwrap_or_else(|| panic!("{text}")).trim())
}

fn files_under(folder: &Path) -> Vec<PathBuf> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        match entry.path().is_dir() {
            true => all.extend(files_under(&entry.path())),
            false => all.push(entry.path()),
        }
    }
    all
}

#[test]
fn a_file_of_one_computer_opens_on_another() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let laptop = Desk::new(&server, "v2-files");
    let tower = laptop.another(&server.url, "tower");
    let body = bytes(3_000_000);
    // A name that Windows doesn't allow. There the file can't be made with it either.
    let name = if cfg!(windows) {
        "Scan A.pdf"
    } else {
        "Scan: A.pdf"
    };
    let file = attachment(name, &body);
    let saved = laptop.ok(&[
        "save",
        "The contract of the office. Notice period on page 2.",
        "--topic",
        "Office",
        "--file",
        file.to_str().unwrap(),
    ]);
    assert!(saved.contains(&format!("{name} is on its way.")), "{saved}");
    let code = code(&saved);
    // A mail program cleans up its folder.
    std::fs::remove_file(&file).unwrap();

    let told = tower.ok(&["get", &code, "--open"]);
    assert!(
        told.contains(&format!("file: {name} still on v2")),
        "{told}"
    );
    let doctor = laptop.command(&["doctor"]).output().unwrap();
    assert!(String::from_utf8_lossy(&doctor.stdout).contains("1 file is on the way, 3 MB"));
    // The computer that has it needs no server for it.
    assert_eq!(
        std::fs::read(opened(&laptop.ok(&["get", &code, "--open"]))).unwrap(),
        body
    );

    laptop.ok(&["files", "send"]);
    let told = tower.ok(&["get", &code]);
    assert!(
        told.contains(&format!("file: {name} 3 MB, application/pdf\n")),
        "{told}"
    );
    let copy = opened(&tower.ok(&["get", &code, "--open"]));
    assert_eq!(std::fs::read(&copy).unwrap(), body);
    assert!(copy.extension().is_some_and(|end| end == "pdf"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(copy.metadata().unwrap().permissions().mode() & 0o777, 0o400);
        // An agent wrote into its copy all the same. The next one gets the file as it was saved.
        std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::write(&copy, b"changed").unwrap();
        assert_eq!(opened(&tower.ok(&["get", &code, "--open"])), copy);
        assert_eq!(std::fs::read(&copy).unwrap(), body);
    }
    // It is found by its name, and nothing waits any more.
    let found = tower.ok(&["search", "scan", "a.pdf", "--projects", "all"]);
    assert!(found.contains(&format!("[file {name} 3 MB]")), "{found}");
    assert!(
        !files_under(&laptop.agent.home)
            .iter()
            .any(|path| path.to_string_lossy().contains("out"))
    );

    // The server loses it. The tower has a copy, and sends it with its next daily look.
    let shelf = std::env::temp_dir().join(format!("cairn-files-{}", server.store.schema()));
    for file in files_under(&shelf) {
        std::fs::remove_file(file).unwrap();
    }
    let lost = laptop
        .another(&server.url, "third")
        .ok(&["get", &code, "--open"]);
    assert!(
        lost.contains("Not opened") && lost.contains("missing on the server"),
        "{lost}"
    );
    tower.ok(&["files", "send"]);
    tower.ok(&["files", "send"]);
    let third = laptop.another(&server.url, "fourth");
    assert_eq!(
        std::fs::read(opened(&third.ok(&["get", &code, "--open"]))).unwrap(),
        body
    );
}

#[test]
fn files_with_keys_never_leave_the_computer() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-files-keys");
    desk.write(".env", "A=1\n");
    desk.write("deploy.yaml", "db:\n  password: k3yb0ard\n");
    let far = "x = 1\n".repeat(400_000) + "aws AKIAABCDEFGHIJKLMNOP\n";
    desk.write("long.txt", &far);
    desk.write("quiet/.cairnignore", "");
    desk.write("quiet/notes.txt", "hello");
    for (file, why) in [
        (".env", "holds_secret"),
        ("deploy.yaml", "holds_secret"),
        ("long.txt", "holds_secret"),
        ("quiet/notes.txt", ".cairnignore"),
        ("nothing.txt", "There is no file nothing.txt here"),
    ] {
        let said = desk.fails(&[
            "save",
            "How it is set up.",
            "--topic",
            "Setup",
            "--file",
            file,
        ]);
        assert!(said.contains(why), "{file}: {said}");
        assert!(!said.contains("k3yb0ard"));
    }
    // Nothing was saved, and no copy was left behind.
    let found = desk.ok(&["search", "how it is set up"]);
    assert!(!found.contains("How it is set up"), "{found}");
    let left: Vec<_> = files_under(&desk.agent.home)
        .into_iter()
        .filter(|path| path.ends_with("bytes"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn the_persons_words_and_the_repository_decide_who_gets_a_file() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-files-who");
    desk.commit("docs/logo.svg", "<svg/>");
    desk.write(".gitignore", "drafts/\n");
    desk.write("drafts/idea.txt", "an idea");
    let (offer, scan) = (
        attachment("offer.pdf", &bytes(10)),
        attachment("scan.pdf", &bytes(20)),
    );
    let mut claude = Claude::start(&desk, "s1");
    let mut place = |answer: &str, path: &str| {
        let (text, refused) = claude.tool(
            "memory_save",
            json!({"answer": answer, "topic": "Shop", "files": [path]}),
        );
        assert!(!refused, "{text}");
        let told = desk.ok(&["get", &code(&text)]);
        let line = told
            .lines()
            .find(|line| line.starts_with("where: "))
            .unwrap()
            .to_owned();
        line.trim_start_matches("where: ").to_owned()
    };
    desk.says("s1", "keep Offer.pdf for the team, please");
    assert!(place("The offer of Budi.", offer.to_str().unwrap()).starts_with("project"));
    assert!(place("The logo for dark pages.", "docs/logo.svg").starts_with("project"));
    assert_eq!(
        place("A scan that I found.", scan.to_str().unwrap()),
        "only you"
    );
    // Git doesn't take it, so the others don't have it either.
    assert_eq!(place("An idea for later.", "drafts/idea.txt"), "only you");
}

/// Cuts the line after some bytes, for its first connections with a large body, and refuses parts that are too large.
struct BadLine {
    url: String,
    passed: Arc<AtomicUsize>,
    cuts: Arc<AtomicUsize>,
}

fn bad_line(to: &str, cuts: usize, after: usize, largest: usize) -> BadLine {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let to = to.trim_start_matches("http://").to_owned();
    let (passed, left) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(cuts)),
    );
    let line = BadLine {
        url,
        passed: passed.clone(),
        cuts: left.clone(),
    };
    thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let (to, passed, left) = (to.clone(), passed.clone(), left.clone());
            thread::spawn(move || one_connection(client, &to, &passed, &left, after, largest));
        }
    });
    line
}

fn one_connection(
    mut client: TcpStream,
    to: &str,
    passed: &AtomicUsize,
    cuts: &AtomicUsize,
    after: usize,
    largest: usize,
) {
    let mut server = TcpStream::connect(to).unwrap();
    let (mut back, mut out) = (server.try_clone().unwrap(), client.try_clone().unwrap());
    thread::spawn(move || {
        let _ = std::io::copy(&mut back, &mut out);
        let _ = out.shutdown(Shutdown::Both);
    });
    let (mut buffer, mut sent) = (vec![0; 16_384], 0);
    while let Ok(n) = client.read(&mut buffer) {
        if n == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&buffer[..n.min(2000)]).to_lowercase();
        let length = text
            .split("content-length: ")
            .nth(1)
            .and_then(|rest| rest.split('\r').next()?.parse::<usize>().ok());
        if length.is_some_and(|length| length > largest) {
            let _ = client.write_all(
                b"HTTP/1.1 413 Too Large\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
            // The rest is read, as a proxy does. Else the answer gets lost.
            while client.read(&mut buffer).is_ok_and(|n| n > 0) {}
            break;
        }
        if server.write_all(&buffer[..n]).is_err() {
            break;
        }
        sent += n;
        passed.fetch_add(n, Ordering::Relaxed);
        if sent > after && cuts.load(Ordering::Relaxed) > 0 {
            cuts.fetch_sub(1, Ordering::Relaxed);
            let _ = client.shutdown(Shutdown::Both);
            break;
        }
    }
    let _ = server.shutdown(Shutdown::Both);
}

#[test]
fn a_file_goes_on_after_a_break_and_gets_through_a_proxy_that_wants_small_parts() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-files-line");
    let line = bad_line(&server.url, 3, 1_500_000, 1_200_000);
    let far = desk.another(&line.url, "far");
    let body = bytes(6_000_000);
    let file = attachment("video.mp4", &body);
    let saved = far.ok(&[
        "save",
        "The recording of the demo.",
        "--topic",
        "Demo",
        "--file",
        file.to_str().unwrap(),
    ]);
    let code = code(&saved);
    for _ in 0..8 {
        // Each start ends at the break: a test doesn't wait for the next try.
        let _ = far
            .command(&["files", "send"])
            .env("CAIRN_TEST_ONE_TRY", "1")
            .output();
    }
    assert_eq!(
        line.cuts.load(Ordering::Relaxed),
        0,
        "the line was never cut"
    );
    assert_eq!(
        std::fs::read(opened(&desk.ok(&["get", &code, "--open"]))).unwrap(),
        body
    );
    let passed = line.passed.load(Ordering::Relaxed);
    assert!(
        passed < body.len() + 4 * 1_048_576 + 100_000,
        "{passed} bytes for a file of {}",
        body.len()
    );
}
