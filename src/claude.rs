//! Claude service status (public status page) and your plan usage limits.
//!
//! Usage comes from the same endpoint Claude Code's /usage uses. It is
//! undocumented, so it may change without warning. It reads Claude Code's saved
//! login token and only ever sends it to api.anthropic.com. If the token has
//! expired, opening Claude Code refreshes it.

use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui;
use serde_json::Value;

const REFRESH: Duration = Duration::from_secs(5 * 60);
const TIMEOUT: Duration = Duration::from_secs(10);
const SIGN_IN: &str = "Open Claude Code to sign in";
const EXPIRED: &str = "Login expired. Open Claude Code to refresh it";

#[derive(Clone)]
pub struct Service {
    /// "none", "minor", "major" or "critical".
    pub indicator: String,
    pub description: String,
}

#[derive(Clone)]
pub struct Limit {
    /// 0–100.
    pub percent: f64,
    /// Unix seconds.
    pub resets_at: Option<u64>,
}

#[derive(Clone)]
pub struct Usage {
    pub session: Option<Limit>,
    pub weekly: Option<Limit>,
}

#[derive(Clone, Default)]
pub struct ClaudeState {
    pub service: Option<Service>,
    pub usage: Option<Usage>,
    pub usage_error: Option<String>,
    /// True after the first fetch attempt finished.
    pub loaded: bool,
}

/// Starts the background refresh thread. Send `()` to force a refresh.
pub fn spawn(shared: Arc<Mutex<ClaudeState>>, ctx: egui::Context) -> mpsc::Sender<()> {
    let (tx, rx) = mpsc::channel::<()>();
    thread::spawn(move || loop {
        let service = fetch_service().ok();
        let usage = fetch_usage();
        {
            let mut state = shared.lock().unwrap();
            state.service = service;
            match usage {
                Ok(u) => {
                    state.usage = Some(u);
                    state.usage_error = None;
                }
                Err(e) => {
                    state.usage = None;
                    state.usage_error = Some(e);
                }
            }
            state.loaded = true;
        }
        ctx.request_repaint();

        match rx.recv_timeout(REFRESH) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    });
    tx
}

fn fetch_service() -> Result<Service, String> {
    let v: Value = ureq::get("https://status.claude.com/api/v2/status.json")
        .timeout(TIMEOUT)
        .call()
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;
    let s = &v["status"];
    Ok(Service {
        indicator: s["indicator"].as_str().unwrap_or("unknown").to_string(),
        description: s["description"].as_str().unwrap_or("").to_string(),
    })
}

fn credentials_path() -> Option<PathBuf> {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".claude")))?;
    Some(dir.join(".credentials.json"))
}

fn fetch_usage() -> Result<Usage, String> {
    let path = credentials_path().ok_or(SIGN_IN)?;
    let text = std::fs::read_to_string(path).map_err(|_| SIGN_IN)?;
    let creds: Value = serde_json::from_str(&text).map_err(|_| SIGN_IN)?;
    let oauth = &creds["claudeAiOauth"];
    let token = oauth["accessToken"].as_str().ok_or(SIGN_IN)?;
    if let Some(expires_ms) = oauth["expiresAt"].as_u64() {
        if expires_ms / 1000 <= now() {
            return Err(EXPIRED.into());
        }
    }

    let response = ureq::get("https://api.anthropic.com/api/oauth/usage")
        .set("Authorization", &format!("Bearer {token}"))
        .set("anthropic-beta", "oauth-2025-04-20")
        .timeout(TIMEOUT)
        .call();
    let v: Value = match response {
        Ok(r) => r.into_json().map_err(|_| "Usage unavailable".to_string())?,
        Err(ureq::Error::Status(401, _)) => return Err(EXPIRED.into()),
        Err(ureq::Error::Status(code, _)) => return Err(format!("Usage unavailable ({code})")),
        Err(_) => return Err("Usage unavailable (offline?)".into()),
    };

    Ok(Usage {
        session: limit(&v["five_hour"]),
        weekly: limit(&v["seven_day"]),
    })
}

fn limit(v: &Value) -> Option<Limit> {
    Some(Limit {
        percent: v["utilization"].as_f64()?,
        resets_at: v["resets_at"].as_str().and_then(parse_rfc3339),
    })
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// "3d 4h", "2h 15m" or "40m" until the given unix time.
pub fn fmt_until(ts: u64) -> String {
    let s = ts.saturating_sub(now());
    let (d, h, m) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{}m", m.max(1))
    }
}

/// Parses timestamps like "2026-12-07T21:20:00.551048+00:00" into unix seconds.
fn parse_rfc3339(s: &str) -> Option<u64> {
    let (date, rest) = s.split_once('T')?;
    let mut parts = date.split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let mo: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    let hh: i64 = rest.get(0..2)?.parse().ok()?;
    let mm: i64 = rest.get(3..5)?.parse().ok()?;
    let ss: i64 = rest.get(6..8)?.parse().ok()?;

    let offset = if rest.ends_with('Z') {
        0
    } else {
        let tz = rest.get(rest.len().checked_sub(6)?..)?;
        let sign = if tz.starts_with('-') { -1 } else { 1 };
        let h: i64 = tz.get(1..3)?.parse().ok()?;
        let m: i64 = tz.get(4..6)?.parse().ok()?;
        sign * (h * 3600 + m * 60)
    };

    let t = days_from_civil(y, mo, d) * 86_400 + hh * 3600 + mm * 60 + ss - offset;
    u64::try_from(t).ok()
}

/// Days since 1970-01-01 for a (proleptic Gregorian) date. Valid for years >= 0.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
