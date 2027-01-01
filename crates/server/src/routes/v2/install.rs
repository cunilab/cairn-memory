//! The install script from this server: it brings the version of this server, and connects the computer to it.

use crate::{AppState, VERSION};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};

const SH: &str = include_str!("../../../../../apps/docs/public/install.sh");
const PS1: &str = include_str!("../../../../../apps/docs/public/install.ps1");

pub async fn script(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Response {
    let text = match name.as_str() {
        "install.sh" => SH,
        "install.ps1" => PS1,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let url = state.public_url(&headers);
    if !is_plain(&url) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let text = filled(text, &url, VERSION);
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response()
}

/// It stands between quotes in a script that somebody runs, and it can come from a header.
fn is_plain(url: &str) -> bool {
    url.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b":/.-_~[]".contains(&byte))
}

fn filled(text: &str, url: &str, version: &str) -> String {
    text.replacen("server=''", &format!("server='{url}'"), 1)
        .replacen("version=''", &format!("version='v{version}'"), 1)
        .replacen("$server = ''", &format!("$server = '{url}'"), 1)
        .replacen("$version = ''", &format!("$version = 'v{version}'"), 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_scripts_name_this_server_and_its_version() {
        for (text, before) in [(SH, ""), (PS1, " ")] {
            let filled = filled(text, "https://cairn.example.com/agent", "0.2.0");
            for line in [
                format!("server{before}={before}'https://cairn.example.com/agent'"),
                format!("version{before}={before}'v0.2.0'"),
            ] {
                assert_eq!(filled.matches(&line).count(), 1, "{line}");
            }
            assert_eq!(text.lines().count(), filled.lines().count());
        }
        assert!(is_plain("http://[::1]:3111") && is_plain("https://a-b.example.com/agent"));
        for bad in [
            "https://a';rm -rf ~;'",
            "https://a$(x)",
            "https://a\nb",
            "https://a`b",
        ] {
            assert!(!is_plain(bad), "{bad}");
        }
    }
}
