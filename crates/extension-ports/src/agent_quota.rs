//! Agent quota meter (docs/extension-ports.md, "Agent Quota"): the AI
//! coding agents' remaining quota in the top bar, after Omarchy's agent
//! usage meter (tuna-os/tuna-desktop#1898).
//!
//! Not a port of a GNOME extension: a Tuna extension of its own, read
//! only, fed by a `ccleft serve` instance's `GET /readings` (one entry per provider account, each
//! with its quota windows). No credentials are read or sent.
//!
//! - Off until `org.tuna.extensions.agent-quota endpoint` names a
//!   server (default empty: nothing is shown and nothing is fetched).
//! - A server on another computer is queried only while `allow-remote`
//!   is also on ([`Config::target`]): the requests leave this computer.
//! - One top-bar menu: the lowest remaining percentage among the
//!   accounts' binding windows, with an icon for the worst state (API v1
//!   cannot colour a label); its menu lists each account and window
//!   with the percentage left and the time to reset.
//! - Polled every [`POLL`] on a worker thread. While the server cannot
//!   be reached the last readings stay, marked out of date, for
//!   [`HIDE_AFTER`]; then the menu goes until the server answers again.
//!
//! The pure part ([`parse_readings`], [`Config::target`], [`Tracker`])
//! turns JSON and time into the request; [`run`] is the loop.

use std::io;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tuna_extension::limits::{valid_text, MAX_MENU_ITEMS, MAX_TEXT};
use tuna_extension::protocol::{Event, MenuItem, Request};
use tuna_extension::sdk::{Extension, Sender};

use crate::http;

/// Rows in the menu at most: a top-bar menu, not the protocol's
/// [`MAX_MENU_ITEMS`] (raised to 256 for Tailscale's Mullvad tree).
const MENU_ROWS: usize = 32;
const _: () = assert!(MENU_ROWS <= MAX_MENU_ITEMS);

pub const ID: &str = "org.tuna.extensions.AgentQuota";
pub const SCHEMA: &str = "org.tuna.extensions.agent-quota";
/// The menu's contribution key.
pub const KEY: &str = "quota";
/// The menu row that fetches again at once.
pub const REFRESH: &str = "refresh";
/// How often the server is asked.
pub const POLL: Duration = Duration::from_secs(60);
/// How often the settings are compared for changes.
pub const SETTINGS_CHECK: Duration = Duration::from_secs(5);
/// How long the last readings stay shown while the server is down.
pub const HIDE_AFTER: Duration = Duration::from_secs(15 * 60);
/// A binding window at or below this percentage is low.
pub const LOW_PERCENT: f64 = 20.0;

pub const ICON_OK: &str = "power-profile-performance-symbolic";
pub const ICON_LOW: &str = "dialog-warning-symbolic";
pub const ICON_EMPTY: &str = "dialog-error-symbolic";
pub const ICON_ATTENTION: &str = "dialog-question-symbolic";

/// An account's state as `ccleft` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ok,
    Limited,
    Exhausted,
    RateLimited,
    AuthRequired,
    Unsupported,
    Error,
}

impl State {
    fn parse(s: &str) -> Self {
        match s {
            "ok" => State::Ok,
            "limited" => State::Limited,
            "exhausted" => State::Exhausted,
            "rate_limited" => State::RateLimited,
            "auth_required" => State::AuthRequired,
            "unsupported" => State::Unsupported,
            // A state this version does not know is shown as an error.
            _ => State::Error,
        }
    }

    /// What a row with no windows says.
    pub fn text(self) -> &'static str {
        match self {
            State::Ok => "No quota reported",
            State::Limited => "Limited",
            State::Exhausted => "Exhausted",
            State::RateLimited => "Not checked: rate limited",
            State::AuthRequired => "Sign-in required",
            State::Unsupported => "Not supported",
            State::Error => "Could not be read",
        }
    }
}

/// One quota window of an account.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub id: String,
    /// `five_hour`, `weekly`, `monthly`, `credits`, …
    pub kind: String,
    pub scope: String,
    /// Whether running out of it stops the agent.
    pub binding: bool,
    pub remaining_pct: f64,
    /// Unix seconds.
    pub resets_at: Option<i64>,
}

/// One provider account.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub provider: String,
    pub account: String,
    /// Where the account's credentials were found (labels only).
    pub homes: Vec<String>,
    pub state: State,
    pub plan: String,
    pub windows: Vec<Window>,
    pub stale: bool,
    pub fetched_at: Option<i64>,
    pub retry_at: Option<i64>,
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn time(v: &Value, key: &str) -> Option<i64> {
    v.get(key).and_then(Value::as_str).and_then(parse_time)
}

/// RFC 3339 (`2026-12-22T15:00:00.710733Z`, `…+01:00`) to Unix seconds.
pub fn parse_time(s: &str) -> Option<i64> {
    let (date, rest) = s.split_once(['T', 't', ' '])?;
    let mut d = date.splitn(3, '-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    let (clock, offset) = if let Some(c) = rest.strip_suffix(['Z', 'z']) {
        (c, 0)
    } else {
        let at = rest.rfind(['+', '-'])?;
        let (c, o) = rest.split_at(at);
        let sign = if o.starts_with('-') { -1 } else { 1 };
        let (h, m) = o[1..].split_once(':')?;
        (
            c,
            sign * (h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60),
        )
    };
    let clock = clock.split('.').next()?;
    let mut c = clock.splitn(3, ':');
    let h: i64 = c.next()?.parse().ok()?;
    let m: i64 = c.next()?.parse().ok()?;
    let sec: i64 = c.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || h > 23 || m > 59 || sec > 60 {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + m * 60 + sec - offset)
}

fn window(v: &Value) -> Option<Window> {
    let num = |k: &str| v.get(k).and_then(Value::as_f64);
    let remaining_pct = num("remaining_pct").or_else(|| {
        let limit = num("limit")?;
        (limit > 0.0).then(|| num("remaining").unwrap_or(0.0) / limit * 100.0)
    })?;
    Some(Window {
        id: text(v, "id"),
        kind: text(v, "kind"),
        scope: text(v, "scope"),
        binding: v.get("binding").and_then(Value::as_bool).unwrap_or(false),
        remaining_pct: remaining_pct.clamp(0.0, 100.0),
        resets_at: time(v, "resets_at"),
    })
}

/// `GET /readings`: an object with a `readings` array, or the bare
/// array. Entries without a provider are skipped; windows without a
/// percentage too.
pub fn parse_readings(body: &[u8]) -> Result<Vec<Reading>, String> {
    let v: Value = serde_json::from_slice(body).map_err(|e| format!("not JSON: {e}"))?;
    let list = match &v {
        Value::Array(a) => a,
        Value::Object(o) => o
            .get("readings")
            .and_then(Value::as_array)
            .ok_or("no readings array")?,
        _ => return Err("no readings array".into()),
    };
    Ok(list
        .iter()
        .filter(|r| !text(r, "provider").is_empty())
        .map(|r| Reading {
            provider: text(r, "provider"),
            account: text(r, "account"),
            homes: r
                .get("homes")
                .and_then(Value::as_array)
                .map(|h| {
                    h.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            state: State::parse(&text(r, "state")),
            plan: text(r, "plan"),
            windows: r
                .get("windows")
                .and_then(Value::as_array)
                .map(|w| w.iter().filter_map(window).collect())
                .unwrap_or_default(),
            stale: r.get("stale").and_then(Value::as_bool).unwrap_or(false),
            fetched_at: time(r, "fetched_at"),
            retry_at: time(r, "retry_at"),
        })
        .collect())
}

/// The settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    /// The `ccleft serve` base URL (`http://host:port`); empty is off.
    pub endpoint: String,
    /// Whether a server on another computer may be queried.
    pub allow_remote: bool,
}

/// A parsed `http://` endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    /// `…/readings` under the URL's own path.
    pub path: String,
}

impl Endpoint {
    /// `http://host[:port][/base]`. Only plain HTTP: the meter reads no
    /// secrets and ships no TLS.
    pub fn parse(url: &str) -> Result<Self, String> {
        let rest = url
            .trim()
            .strip_prefix("http://")
            .ok_or("the endpoint must start with http://")?;
        let (authority, base) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, ""),
        };
        if authority.is_empty() || authority.contains('@') {
            return Err("the endpoint needs a host and no user name".into());
        }
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let (host, after) = v6.split_once(']').ok_or("unclosed [ in the host")?;
            (host.to_owned(), after.strip_prefix(':'))
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (h.to_owned(), Some(p)),
                None => (authority.to_owned(), None),
            }
        };
        let port = match port {
            Some(p) => p.parse().map_err(|_| format!("bad port {p:?}"))?,
            None => 80,
        };
        if host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
        {
            return Err(format!("bad host {host:?}"));
        }
        let base = base.split(['?', '#']).next().unwrap_or("");
        Ok(Self {
            host,
            port,
            path: format!("{}/readings", base.trim_end_matches('/')),
        })
    }

    /// `localhost` or a loopback address. Any other name counts as
    /// another computer, even one that resolves to loopback.
    pub fn is_local(&self) -> bool {
        self.host.eq_ignore_ascii_case("localhost")
            || self.host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }

    /// The addresses to try: for a local endpoint, loopback ones only.
    fn addrs(&self) -> io::Result<Vec<SocketAddr>> {
        let all = (self.host.as_str(), self.port).to_socket_addrs()?;
        Ok(all
            .filter(|a| !self.is_local() || a.ip().is_loopback())
            .collect())
    }

    fn host_header(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// `GET /readings`, read only: no credentials, no body.
    pub fn fetch(&self) -> Result<Vec<Reading>, String> {
        let addrs = self.addrs().map_err(|e| e.to_string())?;
        let mut last = format!("{} has no usable address", self.host);
        for addr in addrs {
            let request = http::Request {
                method: "GET",
                path: &self.path,
                host: &self.host_header(),
                ..Default::default()
            };
            match http::tcp(addr, &request) {
                Ok(r) if r.ok() => return parse_readings(&r.body),
                Ok(r) => return Err(format!("HTTP {}", r.status)),
                Err(e) => last = e.to_string(),
            }
        }
        Err(last)
    }
}

impl Config {
    /// What to query: `None` while off (no endpoint), `Some(Err)` when
    /// the endpoint is unusable or is another computer and
    /// `allow-remote` is off. Either way nothing is fetched or shown.
    pub fn target(&self) -> Option<Result<Endpoint, String>> {
        if self.endpoint.trim().is_empty() {
            return None;
        }
        Some(Endpoint::parse(&self.endpoint).and_then(|ep| {
            if ep.is_local() || self.allow_remote {
                Ok(ep)
            } else {
                Err(format!(
                    "{} is another computer: turn on \"Query Another Computer\" to send requests there",
                    ep.host
                ))
            }
        }))
    }

    /// From `org.tuna.extensions.agent-quota`.
    pub fn read(settings: &gio::Settings) -> Self {
        use gio::prelude::*;
        Self {
            endpoint: settings.string("endpoint").to_string(),
            allow_remote: settings.boolean("allow-remote"),
        }
    }
}

/// Plain, bounded text for the shell.
fn clean(s: &str) -> String {
    let mut out: String = s
        .chars()
        .filter(|c| valid_text(c.encode_utf8(&mut [0; 4]), 4, false))
        .collect();
    while out.len() > MAX_TEXT {
        out.pop();
    }
    out
}

/// `3d 4h`, `5h 12m`, `12m`, `<1m`.
pub fn countdown(seconds: i64) -> String {
    let m = seconds.max(0) / 60;
    let (d, h, m) = (m / 1440, m / 60 % 24, m % 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        "<1m".into()
    }
}

/// `weekly` → `Weekly`, `five_hour` → `5-hour`, with the scope.
fn window_name(w: &Window) -> String {
    let kind = match w.kind.as_str() {
        "five_hour" => "5-hour".to_owned(),
        "" => w.id.clone(),
        k => {
            let k = k.replace('_', " ");
            let mut c = k.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    };
    if w.scope.is_empty() {
        kind
    } else {
        format!("{kind} ({})", w.scope)
    }
}

/// The top bar's severity, worst last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    /// No percentage to show: accounts need sign-in, are rate limited
    /// or failed.
    Attention,
    Low,
    Empty,
}

impl Level {
    pub fn icon(self) -> &'static str {
        match self {
            Level::Ok => ICON_OK,
            Level::Attention => ICON_ATTENTION,
            Level::Low => ICON_LOW,
            Level::Empty => ICON_EMPTY,
        }
    }
}

/// The lowest remaining percentage among binding windows, its account
/// and window, and the level the menu shows.
pub fn summary(readings: &[Reading]) -> (Option<(f64, String)>, Level) {
    let mut worst: Option<(f64, String)> = None;
    let mut level = Level::Ok;
    let mut any_percent = false;
    for r in readings {
        match r.state {
            State::Exhausted => level = level.max(Level::Empty),
            State::Limited => level = level.max(Level::Low),
            State::RateLimited | State::AuthRequired | State::Error => {
                level = level.max(Level::Attention)
            }
            State::Ok | State::Unsupported => {}
        }
        if r.state == State::Unsupported {
            continue;
        }
        for w in r.windows.iter().filter(|w| w.binding) {
            any_percent = true;
            if worst.as_ref().is_none_or(|(p, _)| w.remaining_pct < *p) {
                worst = Some((
                    w.remaining_pct,
                    format!("{} {}", r.provider, window_name(w).to_lowercase()),
                ));
            }
        }
    }
    if let Some((p, _)) = &worst {
        if *p <= 0.0 {
            level = level.max(Level::Empty);
        } else if *p <= LOW_PERCENT {
            level = level.max(Level::Low);
        }
    }
    // Some accounts failing while others report is not worse than low.
    if any_percent && level == Level::Attention {
        level = Level::Ok;
    }
    (worst, level)
}

fn percent(p: f64) -> String {
    format!("{}%", p.floor() as i64)
}

/// The menu for `readings` fetched at `fetched` (Unix seconds); `down`
/// is set while the server cannot be reached.
pub fn request(readings: &[Reading], now: i64, fetched: i64, down: bool) -> Option<Request> {
    if readings.is_empty() {
        return None;
    }
    let (worst, level) = summary(readings);
    let label = worst.as_ref().map(|(p, _)| percent(*p)).unwrap_or_default();
    let age = countdown(now - fetched);
    let mut tooltip = match &worst {
        Some((p, which)) => format!("Agent quota: {} left ({which})", percent(*p)),
        None => "Agent quota: no account reports a quota".to_owned(),
    };
    if down {
        tooltip.push_str(&format!(" · server unreachable, from {age} ago"));
    }
    let mut sorted: Vec<&Reading> = readings.iter().collect();
    sorted.sort_by(|a, b| (&a.provider, &a.homes).cmp(&(&b.provider, &b.homes)));
    // Room for accounts: the rest is "N more", separator, status and
    // refresh.
    let room = MENU_ROWS - 4;
    let mut items = Vec::new();
    let mut hidden = 0;
    let mut n = 0;
    for r in sorted {
        let mut rows = Vec::new();
        let mut title = r.provider.clone();
        if !r.homes.is_empty() {
            title.push_str(&format!(" · {}", r.homes.join(", ")));
        }
        if !r.plan.is_empty() {
            title.push_str(&format!(" ({})", r.plan));
        }
        rows.push(MenuItem::header(&clean(&title)));
        let stale = if r.stale { " · out of date" } else { "" };
        if r.windows.is_empty() {
            let mut detail = String::new();
            if let Some(at) = r.retry_at.filter(|at| *at > now) {
                detail = format!("retry in {}", countdown(at - now));
            }
            detail.push_str(stale);
            n += 1;
            rows.push(
                MenuItem::action(&format!("row{n}"), r.state.text())
                    .with_detail(detail.trim_start_matches(" · "), "")
                    .insensitive(),
            );
        }
        for w in &r.windows {
            let mut detail = format!("{} left", percent(w.remaining_pct));
            if let Some(at) = w.resets_at {
                detail.push_str(&format!(" · resets in {}", countdown(at - now)));
            }
            detail.push_str(stale);
            n += 1;
            rows.push(
                MenuItem::action(&format!("row{n}"), &clean(&window_name(w)))
                    .with_detail(&clean(&detail), "")
                    .insensitive(),
            );
        }
        if items.len() + rows.len() > room {
            hidden += 1;
            continue;
        }
        items.extend(rows);
    }
    if hidden > 0 {
        items.push(MenuItem::action("more", &format!("{hidden} more accounts")).insensitive());
    }
    items.push(MenuItem::separator());
    let status = if down {
        format!("Server unreachable · from {age} ago")
    } else {
        format!("Updated {age} ago")
    };
    items.push(MenuItem::action("status", &status).insensitive());
    items.push(MenuItem::action(REFRESH, "Refresh").with_icon("view-refresh-symbolic"));
    Some(Request::SetPanelMenu {
        key: KEY.into(),
        icon: level.icon().into(),
        label,
        tooltip: clean(&tooltip),
        items,
        placement: None,
        tone: Default::default(),
    })
}

/// The last good readings and whether the server answers now.
#[derive(Debug, Clone, Default)]
pub struct Tracker {
    last: Option<(Vec<Reading>, i64)>,
    down: bool,
}

impl Tracker {
    /// Record one fetch at `now` (Unix seconds).
    pub fn record(&mut self, result: Result<Vec<Reading>, String>, now: i64) {
        match result {
            Ok(readings) => {
                self.last = Some((readings, now));
                self.down = false;
            }
            Err(_) => self.down = true,
        }
    }

    /// The menu now: the last readings, marked while the server is
    /// down, gone once they are older than [`HIDE_AFTER`].
    pub fn request(&self, now: i64) -> Option<Request> {
        let (readings, at) = self.last.as_ref()?;
        if self.down && now - at > HIDE_AFTER.as_secs() as i64 {
            return None;
        }
        request(readings, now, *at, self.down)
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Without a target nothing is due, so only the settings are looked at again.
fn wait_for_events(target_is_set: bool, until_poll: Duration) -> Duration {
    let until_poll = if target_is_set {
        until_poll
    } else {
        SETTINGS_CHECK
    };
    SETTINGS_CHECK
        .min(until_poll)
        .max(Duration::from_millis(100))
}

/// The poller: reads the settings, fetches, publishes, all off the
/// thread that answers the shell's pings.
fn worker(sender: Sender, rx: mpsc::Receiver<Event>, mut config: impl FnMut() -> Config) {
    let mut current = Config::default();
    let mut tracker = Tracker::default();
    let mut shown: Option<Request> = None;
    let mut next_poll = Instant::now();
    loop {
        let read = config();
        if read != current {
            current = read;
            tracker = Tracker::default();
            next_poll = Instant::now();
            if let Some(Err(why)) = current.target() {
                eprintln!("tuna-ext-agent-quota: not fetching: {why}");
            }
        }
        let target = current.target().and_then(Result::ok);
        let target_is_set = target.is_some();
        if target.is_some() && Instant::now() >= next_poll {
            if let Some(ep) = &target {
                let result = ep.fetch();
                if let Err(e) = &result {
                    eprintln!("tuna-ext-agent-quota: {}: {e}", current.endpoint);
                }
                tracker.record(result, unix_now());
            }
            next_poll = Instant::now() + POLL;
        }
        let request = target.and_then(|_| tracker.request(unix_now()));
        if request != shown {
            let sent = match &request {
                Some(r) => sender.send(r),
                None => sender.send(&Request::Remove { key: KEY.into() }),
            };
            if sent.is_err() {
                return;
            }
            shown = request;
        }
        let wait = wait_for_events(
            target_is_set,
            next_poll.saturating_duration_since(Instant::now()),
        );
        match rx.recv_timeout(wait) {
            Ok(Event::MenuItem { item, .. }) if item == REFRESH => next_poll = Instant::now(),
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// The extension: events on this thread (pings are answered at once),
/// polling on a worker that calls `config` for the current settings.
pub fn run(ext: &mut Extension, config: impl FnMut() -> Config + Send + 'static) -> io::Result<()> {
    let (tx, rx) = mpsc::channel();
    let sender = ext.sender();
    let handle = std::thread::spawn(move || worker(sender, rx, config));
    while let Some(event) = ext.next_event()? {
        if tx.send(event).is_err() {
            break;
        }
    }
    drop(tx);
    let _ = handle.join();
    Ok(())
}

#[cfg(test)]
mod tests;
