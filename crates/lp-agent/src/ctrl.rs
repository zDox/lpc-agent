//! Blocking HTTP client for the controller API, and controller discovery.

use lp_api::{
    AgentRelease, ClipView, ModBatch, PairLink, PairLinkRequest, PairLinkState, PairRequest,
    PairResponse, PhoneLink, TimeResponse,
};
use serde::de::DeserializeOwned;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum CallError {
    #[error("transport: {0}")]
    Transport(String),
    #[error("HTTP {0}: {1}")]
    Status(u16, String),
    #[error("bad answer: {0}")]
    Decode(String),
}

impl CallError {
    /// A 4xx other than 408/429 will not get better by retrying.
    pub fn is_permanent(&self) -> bool {
        matches!(self, CallError::Status(c, _) if (400..500).contains(c) && *c != 408 && *c != 429)
    }
}

#[derive(Clone)]
pub struct Controller {
    agent: ureq::Agent,
    upload_agent: ureq::Agent,
    pub base: String,
}

fn make_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .into()
}

fn finish(
    resp: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<String, CallError> {
    let mut resp = resp.map_err(|e| CallError::Transport(e.to_string()))?;
    let code = resp.status().as_u16();
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| CallError::Transport(e.to_string()))?;
    if (200..300).contains(&code) {
        Ok(body)
    } else {
        let msg = serde_json::from_str::<lp_api::ApiError>(&body)
            .map(|e| e.error)
            .unwrap_or(body);
        Err(CallError::Status(code, msg.chars().take(200).collect()))
    }
}

fn decode<T: DeserializeOwned>(s: &str) -> Result<T, CallError> {
    serde_json::from_str(s).map_err(|e| CallError::Decode(e.to_string()))
}

impl Controller {
    pub fn new(base: &str) -> Self {
        Self {
            agent: make_agent(Duration::from_secs(4)),
            upload_agent: make_agent(Duration::from_secs(180)),
            base: base.trim_end_matches('/').to_string(),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    /// The public state (what the player page shows).
    pub fn state(&self) -> Result<lp_api::State, CallError> {
        decode(&finish(self.agent.get(&self.url("/api/state")).call())?)
    }

    pub fn health(&self) -> bool {
        finish(self.agent.get(&self.url("/api/health")).call()).is_ok()
    }

    pub fn time(&self) -> Result<i64, CallError> {
        let t: TimeResponse = decode(&finish(self.agent.get(&self.url("/api/time")).call())?)?;
        Ok(t.now_ms)
    }

    pub fn pair(&self, req: &PairRequest) -> Result<PairResponse, CallError> {
        let body = serde_json::to_string(req).map_err(|e| CallError::Decode(e.to_string()))?;
        decode(&finish(
            self.agent
                .post(&self.url("/api/agent/pair"))
                .header("Content-Type", "application/json")
                .send(body),
        )?)
    }

    pub fn pair_link(&self, hostname: &str) -> Result<PairLink, CallError> {
        let body = serde_json::to_string(&PairLinkRequest {
            hostname: hostname.to_string(),
        })
        .map_err(|e| CallError::Decode(e.to_string()))?;
        let mut link: PairLink = decode(&finish(
            self.agent
                .post(&self.url("/api/agent/pair-link"))
                .header("Content-Type", "application/json")
                .send(body),
        )?)?;
        link.url = self.page_link("/pair#k=", &link.key)?;
        Ok(link)
    }

    pub fn pair_link_poll(&self, key: &str) -> Result<PairLinkState, CallError> {
        decode(&finish(
            self.agent
                .get(&self.url(&format!("/api/agent/pair-link/{key}")))
                .call(),
        )?)
    }

    /// One-time link that logs the browser in as this PC's player (tray "Open my page").
    pub fn phone_link(&self, token: &str) -> Result<PhoneLink, CallError> {
        let mut link: PhoneLink = decode(&finish(
            self.agent
                .post(&self.url("/api/agent/phone-link"))
                .header("Authorization", &format!("Bearer {token}"))
                .send(""),
        )?)?;
        link.url = self.page_link("/me#c=", &link.code)?;
        Ok(link)
    }

    /// `<base><path><secret>`, built here: the agent opens it in the browser, so the answer's own
    /// `url` is ignored. A host posing as the controller can then at most show a page of itself,
    /// never make the shell start something.
    fn page_link(&self, path: &str, secret: &str) -> Result<String, CallError> {
        if valid_secret(secret) {
            Ok(format!("{}{path}{secret}", self.base))
        } else {
            Err(CallError::Decode(
                "link code with unexpected characters".into(),
            ))
        }
    }

    pub fn pair_poll(&self, device: &str) -> Result<PairResponse, CallError> {
        decode(&finish(
            self.agent
                .get(&self.url(&format!("/api/agent/pair/{device}")))
                .call(),
        )?)
    }

    pub fn upload_clip(
        &self,
        token: &str,
        clip: &str,
        mp4: Vec<u8>,
    ) -> Result<ClipView, CallError> {
        let req = self
            .upload_agent
            .post(&self.url(&format!("/api/agent/clips/{clip}")))
            .header("Authorization", &format!("Bearer {token}"))
            .header("Content-Type", "video/mp4");
        decode(&finish(req.send(&mp4[..]))?)
    }

    /// The clip's thumbnail (JPEG, at most 512 KiB). 204 on success.
    pub fn upload_thumb(&self, token: &str, clip: &str, jpeg: &[u8]) -> Result<(), CallError> {
        let req = self
            .agent
            .post(&self.url(&format!("/api/agent/clips/{clip}/thumb")))
            .header("Authorization", &format!("Bearer {token}"))
            .header("Content-Type", "image/jpeg");
        finish(req.send(jpeg)).map(|_| ())
    }

    pub fn release(&self) -> Result<AgentRelease, CallError> {
        decode(&finish(
            self.agent.get(&self.url("/api/agent/release")).call(),
        )?)
    }

    pub fn release_exe(&self) -> Result<Vec<u8>, CallError> {
        let mut r = self
            .upload_agent
            .get(&self.url("/api/agent/release/lpc-agent.exe"))
            .call()
            .map_err(|e| CallError::Transport(e.to_string()))?;
        if !r.status().is_success() {
            return Err(CallError::Status(r.status().as_u16(), String::new()));
        }
        r.body_mut()
            .with_config()
            .limit(64 << 20)
            .read_to_vec()
            .map_err(|e| CallError::Transport(e.to_string()))
    }

    pub fn mod_lines(&self, token: &str, batch: &ModBatch) -> Result<(), CallError> {
        let body = serde_json::to_string(batch).map_err(|e| CallError::Decode(e.to_string()))?;
        finish(
            self.agent
                .post(&self.url("/api/agent/mod-lines"))
                .header("Authorization", &format!("Bearer {token}"))
                .header("Content-Type", "application/json")
                .send(body),
        )
        .map(|_| ())
    }

    /// `ws://host/api/agent/ws?token=…`
    pub fn ws_url(&self, token: &str) -> String {
        let rest = self
            .base
            .strip_prefix("https://")
            .map(|r| ("wss", r))
            .or_else(|| self.base.strip_prefix("http://").map(|r| ("ws", r)));
        let (scheme, rest) = rest.unwrap_or(("ws", &self.base));
        format!("{scheme}://{rest}/api/agent/ws?token={token}")
    }
}

/// Pairing keys and phone codes are URL-safe base64 (the controller's `generate_token`).
pub fn valid_secret(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// First candidate for which `probe` succeeds. `preferred` (last known good) is tried first, but
/// only while it is still one of the configured addresses.
pub fn discover(
    candidates: &[String],
    preferred: Option<&str>,
    probe: impl Fn(&str) -> bool,
) -> Option<String> {
    preferred
        .filter(|p| candidates.iter().any(|c| c == p))
        .into_iter()
        .chain(candidates.iter().map(String::as_str))
        .find(|u| probe(u))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discover_order_and_preferred() {
        let c = vec![
            "http://a".to_string(),
            "http://b".to_string(),
            "http://c".to_string(),
        ];
        assert_eq!(
            discover(&c, None, |u| u != "http://a"),
            Some("http://b".into())
        );
        assert_eq!(
            discover(&c, Some("http://c"), |_| true),
            Some("http://c".into())
        );
        assert_eq!(
            discover(&c, Some("http://zz"), |u| u == "http://c"),
            Some("http://c".into())
        );
        assert_eq!(discover(&c, None, |_| false), None);
        // a stale "last known good" that is no longer configured is never tried
        assert_eq!(
            discover(&c, Some("http://zz"), |_| true),
            Some("http://a".into())
        );
    }

    #[test]
    fn link_secrets() {
        assert!(valid_secret("Ab9-_x"));
        for bad in ["", "a b", "a/b", "a#b", "a?b", "a\\b", &"a".repeat(129)] {
            assert!(!valid_secret(bad), "{bad}");
        }
    }

    #[test]
    fn ws_url_schemes() {
        assert_eq!(
            Controller::new("http://lanserver.lan/").ws_url("tk"),
            "ws://lanserver.lan/api/agent/ws?token=tk"
        );
        assert_eq!(
            Controller::new("https://x:8443").ws_url("t"),
            "wss://x:8443/api/agent/ws?token=t"
        );
    }

    #[test]
    fn permanent_errors() {
        assert!(CallError::Status(404, String::new()).is_permanent());
        assert!(CallError::Status(403, String::new()).is_permanent());
        assert!(!CallError::Status(429, String::new()).is_permanent());
        assert!(!CallError::Status(503, String::new()).is_permanent());
        assert!(!CallError::Transport("x".into()).is_permanent());
    }

    /// One-shot-per-request HTTP server answering from a (method+path) table.
    fn serve(
        routes: Vec<(&'static str, u16, String)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let n = routes.len();
        let h = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..n {
                let (mut s, _) = l.accept().unwrap();
                let mut buf = vec![0u8; 65536];
                let k = s.read(&mut buf).unwrap();
                // drain the rest of the body so closing does not reset the connection
                s.set_read_timeout(Some(std::time::Duration::from_millis(30)))
                    .unwrap();
                while s.read(&mut [0u8; 4096]).is_ok_and(|n| n > 0) {}
                let req = String::from_utf8_lossy(&buf[..k]).to_string();
                let first = req.lines().next().unwrap_or("").to_string();
                let (code, body) = routes
                    .iter()
                    .find(|(p, _, _)| first.starts_with(p))
                    .map_or((404, "{\"error\":\"nope\"}".to_string()), |(_, c, b)| {
                        (*c, b.clone())
                    });
                let auth = req
                    .lines()
                    .any(|l| l.eq_ignore_ascii_case("authorization: bearer tok"));
                seen.push(format!("{first} auth={auth}"));
                let _ = write!(
                    s,
                    "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
            seen
        });
        (base, h)
    }

    #[test]
    fn talks_to_a_fake_controller() {
        let clip = r#"{"id":"c1","rule":"r","title":"t","score":1.0,"event":"e","slot":"s","match_no":null,"player":"p","start_ms":1,"end_ms":2,"status":"uploaded","hidden":false,"url":"/clips/c1.mp4"}"#;
        let (base, h) = serve(vec![
            ("GET /api/health", 200, r#"{"ok":true}"#.into()),
            ("GET /api/time", 200, r#"{"now_ms":1234}"#.into()),
            (
                "POST /api/agent/pair-link",
                200,
                r#"{"key":"k","url":"C:\\Windows\\System32\\cmd.exe","expires_at":1}"#.into(),
            ),
            (
                "GET /api/agent/pair-link/k",
                200,
                r#"{"player":"p01"}"#.into(),
            ),
            ("POST /api/agent/clips/c1", 200, clip.into()),
            ("POST /api/agent/clips/c1/thumb", 204, String::new()),
            (
                "POST /api/agent/clips/c2",
                404,
                r#"{"error":"not yours"}"#.into(),
            ),
        ]);
        let c = Controller::new(&base);
        assert!(c.health());
        assert_eq!(c.time().unwrap(), 1234);
        // the answer's url is ignored: the link is built from the address the agent talks to
        assert_eq!(c.pair_link("PC").unwrap().url, format!("{base}/pair#k=k"));
        assert_eq!(
            c.pair_link_poll("k").unwrap().player.as_deref(),
            Some("p01")
        );
        assert_eq!(c.upload_clip("tok", "c1", vec![1, 2, 3]).unwrap().id, "c1");
        let e = c.upload_clip("tok", "c2", vec![1]).unwrap_err();
        assert!(
            e.is_permanent() && e.to_string().contains("not yours"),
            "{e}"
        );
        c.upload_thumb("tok", "c1", &[0xFF, 0xD8, 0xFF, 0xD9])
            .unwrap();
        let seen = h.join().unwrap();
        assert!(seen[3].contains("auth=false"), "{seen:?}"); // pairing: no token yet
        assert!(seen[4].contains("auth=true"), "{seen:?}");
        assert!(
            seen[6].starts_with("POST /api/agent/clips/c1/thumb"),
            "{seen:?}"
        );
        assert!(seen[6].contains("auth=true"), "{seen:?}");
    }
}
