//! OAuth "authorization code with PKCE" against accounts.spotify.com.
//!
//! The browser is sent to Spotify's consent page and redirected back to a
//! one-shot HTTP listener on 127.0.0.1. No client secret is involved.

use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

const AUTHORIZE_URL: &str = "https://accounts.spotify.com/authorize";
const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
/// How long we wait for the user to finish in the browser.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Deserialize)]
pub struct TokenResponse {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default = "default_expiry")]
    pub expires_in: u64,
}

fn default_expiry() -> u64 {
    3600
}

fn random_token(bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|e| format!("no secure random source: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

pub fn challenge_for(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// What the browser sent back to our listener.
#[derive(Debug, PartialEq)]
pub enum Callback {
    Code { code: String, state: String },
    Denied(String),
    /// Some other request (favicon, wrong path): keep waiting.
    Unrelated,
}

/// Parse the first line of an HTTP request, e.g. `GET /callback?code=..&state=.. HTTP/1.1`.
pub fn parse_callback(request_line: &str, expected_path: &str) -> Callback {
    let mut parts = request_line.split_whitespace();
    let (Some("GET"), Some(target)) = (parts.next(), parts.next()) else {
        return Callback::Unrelated;
    };
    let Ok(url) = reqwest::Url::parse(&format!("http://127.0.0.1{target}")) else {
        return Callback::Unrelated;
    };
    if url.path() != expected_path {
        return Callback::Unrelated;
    }
    let (mut code, mut state, mut error) = (None, None, None);
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "error" => error = Some(v.into_owned()),
            _ => {}
        }
    }
    if let Some(e) = error {
        return Callback::Denied(e);
    }
    match (code, state) {
        (Some(code), Some(state)) => Callback::Code { code, state },
        _ => Callback::Unrelated,
    }
}

fn page(title: &str, body: &str) -> String {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Tzlil</title></head>\
         <body style=\"font-family:system-ui,sans-serif;background:#121416;color:#e8eaed;\
         display:flex;align-items:center;justify-content:center;height:100vh;margin:0\">\
         <div style=\"text-align:center\"><h1>{title}</h1><p>{body}</p></div></body></html>"
    );
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        html.len(),
        html
    )
}

/// Run the whole flow. `on_url` receives the consent URL (so the UI can show it in
/// case the browser does not open by itself).
pub async fn authorize(
    http: &reqwest::Client,
    client_id: &str,
    redirect_uri: &str,
    scopes: &[&str],
    on_url: impl FnOnce(&str),
) -> Result<TokenResponse, String> {
    let redirect = reqwest::Url::parse(redirect_uri).map_err(|e| e.to_string())?;
    let port = redirect.port().ok_or("redirect URI has no port")?;
    let path = redirect.path().to_string();

    let listener = TcpListener::bind(("127.0.0.1", port)).await.map_err(|e| {
        format!("Could not listen on 127.0.0.1:{port} ({e}). Is another login still open?")
    })?;

    let verifier = random_token(48)?;
    let state = random_token(16)?;
    let mut url = reqwest::Url::parse(AUTHORIZE_URL).map_err(|e| e.to_string())?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("scope", &scopes.join(" "))
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("state", &state)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", &challenge_for(&verifier));

    on_url(url.as_str());
    if let Err(e) = open::that(url.as_str()) {
        log::warn!("could not open the browser: {e}");
    }

    let code = tokio::time::timeout(LOGIN_TIMEOUT, wait_for_code(&listener, &path, &state))
        .await
        .map_err(|_| "Timed out waiting for the browser login.".to_string())??;
    drop(listener);

    let resp = http
        .post(TOKEN_URL)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect_uri),
            ("client_id", client_id),
            ("code_verifier", verifier.as_str()),
        ])
        .send()
        .await
        .map_err(|e| format!("Could not reach accounts.spotify.com: {e}"))?;
    read_token(resp).await
}

async fn wait_for_code(listener: &TcpListener, path: &str, state: &str) -> Result<String, String> {
    loop {
        let (mut stream, _) = listener.accept().await.map_err(|e| e.to_string())?;
        // Read the request head. It is tiny; 8 KiB is plenty.
        let mut buf = Vec::with_capacity(2048);
        let mut chunk = [0u8; 1024];
        let read = tokio::time::timeout(Duration::from_secs(5), async {
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 8192 {
                match stream.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
        })
        .await;
        if read.is_err() {
            continue;
        }
        let head = String::from_utf8_lossy(&buf);
        let first_line = head.lines().next().unwrap_or("");

        let (reply, result) = match parse_callback(first_line, path) {
            Callback::Code { code, state: got } if got == state => (
                page("Connected", "You can close this tab and return to Tzlil."),
                Some(Ok(code)),
            ),
            Callback::Code { .. } => (
                page("Login failed", "The response did not match this login attempt."),
                Some(Err("Login response did not match (state mismatch).".to_string())),
            ),
            Callback::Denied(e) => (
                page("Login cancelled", "Return to Tzlil to try again."),
                Some(Err(format!("Spotify refused the login: {e}"))),
            ),
            Callback::Unrelated => (
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string(),
                None,
            ),
        };
        let _ = stream.write_all(reply.as_bytes()).await;
        let _ = stream.shutdown().await;
        if let Some(r) = result {
            return r;
        }
    }
}

async fn read_token(resp: reqwest::Response) -> Result<TokenResponse, String> {
    let status = resp.status();
    let body = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("Spotify rejected the token request ({status}): {body}"));
    }
    serde_json::from_str(&body).map_err(|e| format!("Unexpected token response: {e}"))
}

/// Exchange a refresh token for a fresh access token (public PKCE client).
pub async fn refresh(
    http: &reqwest::Client,
    client_id: &str,
    refresh_token: &str,
) -> Result<TokenResponse, String> {
    let resp = http
        .post(TOKEN_URL)
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", client_id),
        ])
        .send()
        .await
        .map_err(|e| format!("Could not reach accounts.spotify.com: {e}"))?;
    read_token(resp).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_matches_rfc7636_example() {
        // Appendix B of RFC 7636.
        assert_eq!(
            challenge_for("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn callback_parsing() {
        assert_eq!(
            parse_callback("GET /callback?code=abc%2B1&state=xyz HTTP/1.1", "/callback"),
            Callback::Code {
                code: "abc+1".into(),
                state: "xyz".into()
            }
        );
        assert_eq!(
            parse_callback("GET /callback?error=access_denied&state=xyz HTTP/1.1", "/callback"),
            Callback::Denied("access_denied".into())
        );
        assert_eq!(parse_callback("GET /favicon.ico HTTP/1.1", "/callback"), Callback::Unrelated);
        assert_eq!(parse_callback("GET /login?code=a&state=b HTTP/1.1", "/callback"), Callback::Unrelated);
        assert_eq!(parse_callback("POST /callback?code=a&state=b HTTP/1.1", "/callback"), Callback::Unrelated);
        assert_eq!(parse_callback("", "/callback"), Callback::Unrelated);
    }

    /// The full listener round-trip, with a fake "browser" hitting the redirect.
    #[tokio::test]
    async fn listener_returns_code_and_ignores_noise() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::spawn(async move {
            for target in ["/favicon.ico", "/cb?code=thecode&state=s1"] {
                let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
                s.write_all(format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
                    .await
                    .unwrap();
                let mut out = String::new();
                s.read_to_string(&mut out).await.unwrap();
                if target.starts_with("/cb") {
                    assert!(out.starts_with("HTTP/1.1 200"));
                    assert!(out.contains("Connected"));
                } else {
                    assert!(out.starts_with("HTTP/1.1 404"));
                }
            }
        });
        let code = wait_for_code(&listener, "/cb", "s1").await.unwrap();
        assert_eq!(code, "thecode");
        client.await.unwrap();
    }

    #[tokio::test]
    async fn listener_rejects_wrong_state() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
            s.write_all(b"GET /cb?code=c&state=evil HTTP/1.1\r\n\r\n").await.unwrap();
        });
        assert!(wait_for_code(&listener, "/cb", "s1").await.is_err());
    }
}
