//! D21-HOST-5. An oversized Grok brief is not injected. A fresh session delivers a short one once.

use super::require_db;
use super::{checkout, hook_at, injected};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

/// D21-HOST-5.
#[test]
fn d21_host_5_oversize_grok_brief_waits_for_a_fresh_session() {
    require_db();
    let briefs = Arc::new(AtomicUsize::new(0));
    let count = briefs.clone();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        for _ in 0..8 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
            let mut buffer = Vec::new();
            let mut chunk = [0_u8; 4096];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        buffer.extend_from_slice(&chunk[..n]);
                        if buffer.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                }
            }
            let head = String::from_utf8_lossy(&buffer);
            let body = if head.contains("/session/brief") {
                let n = count.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let long = "x".repeat(4_000);
                    json_body(&serde_json::json!({"brief": long}).to_string())
                } else {
                    json_body(r#"{"brief":"VALID HANDOFF"}"#)
                }
            } else {
                json_body(r#"{"ok":true}"#)
            };
            let _ = stream.write_all(&body);
        }
    });
    let home = std::env::temp_dir().join(format!("cairn-d21-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("cairn")).unwrap();
    std::fs::write(
        home.join("cairn/config.json"),
        format!(r#"{{"url":"http://{address}","token":"cairn-device-journey"}}"#),
    )
    .unwrap();
    let repo = checkout("d21-host-5");
    let grok = |session: &str| {
        hook_at(
            &home,
            &repo,
            "grok",
            "PostToolUse",
            session,
            serde_json::json!({
                "toolName": "Bash",
                "toolUseId": session,
                "toolInput": {"command": "pwd"},
                "toolResult": {"exit_code": 0}
            }),
        )
    };
    let first = injected(&grok("d21-day1"));
    assert!(!first.contains(&"x".repeat(100)), "{first}");
    assert!(!first.contains("VALID HANDOFF"), "{first}");
    let second = injected(&grok("d21-day2"));
    assert!(second.contains("VALID HANDOFF"), "{second}");
    assert_eq!(second.matches("VALID HANDOFF").count(), 1, "{second}");
    let third = injected(&grok("d21-day2"));
    assert!(!third.contains("VALID HANDOFF"), "{third}");
    drop(server);
}

fn json_body(body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}
