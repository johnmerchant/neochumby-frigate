//! Frigate's HTTP API, as much of it as this needs: its cameras, their
//! latest pictures, and its events with theirs. Every request is a GET, but
//! for the login (POST /api/login), which Frigate has no other way to do.
//!
//! <https://docs.frigate.video/integrations/api/>

use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;
use ureq::Agent;
use ureq::http::{Response, StatusCode, header};
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{Connector, TcpConnector};

use super::settings::Settings;
use super::tls::{self, Tls};
use crate::Problem;

/// How long a whole request may take: Frigate is on the owner's network.
const TIMEOUT: Duration = Duration::from_secs(8);
/// The most of an answer that is read. A configuration of many cameras is a
/// megabyte or so.
const MOST: u64 = 16 * 1024 * 1024;
/// How long until a login that was refused is tried again: Frigate may
/// limit how often one may fail, for everyone.
const LOGIN_AGAIN: Duration = Duration::from_secs(5 * 60);

/// A camera, as Frigate knows it and as it is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Camera {
    pub name: String,
    pub title: String,
}

/// An event, as Frigate lists it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Event {
    pub id: String,
    pub camera: String,
    pub label: String,
    /// A name for who or what it was; a string, or with its score in a list.
    #[serde(default)]
    sub_label: Value,
    pub start_time: f64,
    #[serde(default)]
    data: Value,
}

impl Event {
    /// `Person 87%`, or `Person: Alex 87%`.
    pub fn title(&self) -> String {
        let mut s = titled(&self.label);
        if let Some(sub) = self.sub_label.as_str().or_else(|| self.sub_label.get(0)?.as_str()) {
            s = format!("{s}: {sub}");
        }
        let score = ["top_score", "score"].iter().find_map(|k| self.data.get(k)?.as_f64()).filter(|s| *s > 0.0);
        match score {
            Some(score) => format!("{s} {:.0}%", score.min(1.0) * 100.0),
            None => s,
        }
    }
}

/// Frigate's `front_door` as `Front door`.
fn titled(name: &str) -> String {
    let s = name.replace('_', " ");
    let mut c = s.chars();
    c.next().map_or(String::new(), |first| first.to_uppercase().chain(c).collect())
}

/// Whether `s` is a name to put in a path as it is: Frigate's cameras and
/// events have no others.
fn plain(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// The cameras of `/api/config`: those that are on, in the order of
/// Frigate's own dashboard; or those `wanted` names, in its order.
fn cameras(config: &Value, wanted: &[String]) -> Option<Vec<Camera>> {
    let all = config.get("cameras")?.as_object()?;
    let mut found: Vec<(i64, Camera)> = all
        .iter()
        .filter(|(name, c)| plain(name) && c.get("enabled").and_then(Value::as_bool) != Some(false))
        .filter(|(name, c)| match wanted {
            [] => c.pointer("/ui/dashboard").and_then(Value::as_bool) != Some(false),
            _ => wanted.contains(name),
        })
        .map(|(name, c)| {
            let title = c.get("friendly_name").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
            let title = title.map_or_else(|| titled(name), String::from);
            let order = c.pointer("/ui/order").and_then(Value::as_i64).unwrap_or(0);
            (order, Camera { name: name.clone(), title })
        })
        .collect();
    match wanted {
        [] => found.sort_by(|a, b| (a.0, &a.1.name).cmp(&(b.0, &b.1.name))),
        _ => found.sort_by_key(|(_, c)| wanted.iter().position(|w| *w == c.name)),
    }
    // A camera is a byte in the messages.
    Some(found.into_iter().map(|(_, c)| c).take(255).collect())
}

/// A picture's bytes, and whether the camera is offline, when Frigate sends
/// the last it had.
pub struct Jpeg {
    pub bytes: Vec<u8>,
    pub offline: bool,
}

pub struct Client {
    settings: Settings,
    agent: Agent,
    /// Frigate's session cookie, `name=value`, once logged in.
    session: Option<String>,
    refused: Option<Instant>,
}

impl Client {
    pub fn new(settings: Settings) -> Result<Client, Problem> {
        let tls = Tls::new(settings.ca.as_deref(), settings.certificate).map_err(|e| {
            eprintln!("neochumby-frigate: ca=: {e}");
            Problem::Setup("The companion can't use the file\nthat ca= names.".into())
        })?;
        let config = Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            // Nothing here redirects but a login page, and a login isn't
            // to be sent on to another server.
            .max_redirects(0)
            .max_redirects_will_error(false)
            // The owner's network: never through a proxy from the
            // environment, which would see the pictures.
            .proxy(None)
            .user_agent("neochumby-frigate")
            .build();
        let connector = ().chain(TcpConnector::default()).chain(tls);
        let agent = Agent::with_parts(config, connector, DefaultResolver::default());
        Ok(Client { settings, agent, session: None, refused: None })
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Keeps the session cookie an answer sets: at the login, and when
    /// Frigate renews it.
    fn keep_session<T>(&mut self, r: &Response<T>) {
        let cookie = r
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .map(str::trim)
            .filter(|c| c.split_once('=').is_some_and(|(n, v)| !n.is_empty() && !v.is_empty()));
        if let Some(c) = cookie {
            self.session = Some(c.to_string());
        }
    }

    fn login(&mut self) -> Result<(), Problem> {
        let Some(login) = &self.settings.login else { return Err(Problem::Login) };
        if self.refused.is_some_and(|t| t.elapsed() < LOGIN_AGAIN) {
            return Err(Problem::Login);
        }
        self.session = None;
        let body = serde_json::json!({ "user": login.user, "password": login.password }).to_string();
        let r = self
            .agent
            .post(format!("{}/api/login", self.settings.url))
            .header(header::CONTENT_TYPE, "application/json")
            .send(body)
            .map_err(problem)?;
        match r.status() {
            StatusCode::OK => self.keep_session(&r),
            StatusCode::UNAUTHORIZED | StatusCode::TOO_MANY_REQUESTS => {
                eprintln!("neochumby-frigate: Frigate refused the login ({})", r.status());
                self.refused = Some(Instant::now());
                return Err(Problem::Login);
            }
            // Where Frigate has logins turned off, there is none to do.
            StatusCode::NOT_FOUND => return Err(Problem::Login),
            s => return Err(Problem::Failed(s.as_u16())),
        }
        if self.session.is_some() { Ok(()) } else { Err(Problem::Failed(0)) }
    }

    fn send(&self, path: &str, query: &[(&str, String)]) -> Result<Response<ureq::Body>, Problem> {
        let mut r = self.agent.get(format!("{}{path}", self.settings.url));
        for (k, v) in query {
            r = r.query(k, v);
        }
        if let Some(c) = &self.session {
            r = r.header(header::COOKIE, c);
        }
        r.call().map_err(problem)
    }

    /// GETs `path`, logging in first if there is a login, and again if the
    /// session has ended. None if it isn't there.
    fn get(&mut self, path: &str, query: &[(&str, String)]) -> Result<Option<Response<ureq::Body>>, Problem> {
        if self.settings.login.is_some() && self.session.is_none() {
            self.login()?;
        }
        let mut r = self.send(path, query)?;
        if r.status() == StatusCode::UNAUTHORIZED {
            self.login()?;
            r = self.send(path, query)?;
        }
        match r.status() {
            StatusCode::OK => {
                if self.settings.login.is_some() {
                    self.keep_session(&r);
                }
                Ok(Some(r))
            }
            StatusCode::NOT_FOUND => Ok(None),
            StatusCode::UNAUTHORIZED => Err(Problem::Login),
            s => Err(Problem::Failed(s.as_u16())),
        }
    }

    fn json(&mut self, path: &str, query: &[(&str, String)]) -> Result<Value, Problem> {
        let r = self.get(path, query)?.ok_or(Problem::Failed(404))?;
        serde_json::from_slice(&body(r)?).map_err(|_| Problem::Failed(0))
    }

    /// A picture; None if Frigate has none.
    fn jpeg(&mut self, path: &str, query: &[(&str, String)]) -> Result<Option<Jpeg>, Problem> {
        let Some(r) = self.get(path, query)? else { return Ok(None) };
        let offline = r.headers().get("x-frigate-offline").is_some_and(|v| v == "true");
        Ok(Some(Jpeg { bytes: body(r)?, offline }))
    }

    pub fn cameras(&mut self) -> Result<Vec<Camera>, Problem> {
        let config = self.json("/api/config", &[])?;
        cameras(&config, &self.settings.cameras).ok_or(Problem::Failed(0))
    }

    /// The camera now, `height` pixels tall.
    pub fn latest(&mut self, camera: &str, height: u16) -> Result<Option<Jpeg>, Problem> {
        self.jpeg(&format!("/api/{camera}/latest.jpg"), &[("height", height.to_string())])
    }

    /// The latest events of `cameras` with one of `labels` (any, if none),
    /// newest first.
    pub fn events(&mut self, cameras: &[Camera], labels: &[String], limit: usize) -> Result<Vec<Event>, Problem> {
        if cameras.is_empty() {
            return Ok(Vec::new());
        }
        let names: Vec<&str> = cameras.iter().map(|c| c.name.as_str()).collect();
        let mut query =
            vec![("cameras", names.join(",")), ("limit", limit.to_string()), ("include_thumbnails", "0".into())];
        if !labels.is_empty() {
            query.push(("labels", labels.join(",")));
        }
        let mut events: Vec<Event> =
            serde_json::from_value(self.json("/api/events", &query)?).map_err(|_| Problem::Failed(0))?;
        // Asked for already; but what is shown is the settings' to say.
        events.retain(|e| {
            plain(&e.id) && names.contains(&e.camera.as_str()) && (labels.is_empty() || labels.contains(&e.label))
        });
        events.sort_by(|a, b| b.start_time.total_cmp(&a.start_time));
        events.truncate(limit);
        Ok(events)
    }

    pub fn thumbnail(&mut self, event: &str) -> Result<Option<Jpeg>, Problem> {
        self.jpeg(&format!("/api/events/{event}/thumbnail.jpg"), &[])
    }

    /// An event's snapshot, `height` pixels tall, or its thumbnail if it
    /// has none.
    pub fn snapshot(&mut self, event: &str, height: u16) -> Result<Option<Jpeg>, Problem> {
        match self.jpeg(&format!("/api/events/{event}/snapshot.jpg"), &[("height", height.to_string())])? {
            Some(j) => Ok(Some(j)),
            None => self.thumbnail(event),
        }
    }
}

fn body(mut r: Response<ureq::Body>) -> Result<Vec<u8>, Problem> {
    r.body_mut().with_config().limit(MOST).read_to_vec().map_err(problem)
}

fn problem(e: ureq::Error) -> Problem {
    if tls::is_certificate(&e) {
        // The check itself has logged what to do.
        return Problem::Certificate;
    }
    eprintln!("neochumby-frigate: asking Frigate: {e}");
    match e {
        ureq::Error::BodyExceedsLimit(_) | ureq::Error::Protocol(_) | ureq::Error::Http(_) => Problem::Failed(0),
        _ => Problem::Unreachable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(c: &[Camera]) -> Vec<&str> {
        c.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn cameras_as_the_dashboard_has_them() {
        let config = json!({ "cameras": {
            "porch": { "enabled": true, "ui": { "order": 2, "dashboard": true } },
            "front_door": { "enabled": true, "ui": { "order": 1 }, "friendly_name": "Front Door" },
            "attic": { "enabled": false },
            "back_garden": {},
            "store": { "ui": { "dashboard": false } },
            "../config": {},
        }});
        let all = cameras(&config, &[]).unwrap();
        assert_eq!(names(&all), ["back_garden", "front_door", "porch"]);
        assert_eq!(all[0].title, "Back garden");
        assert_eq!(all[1].title, "Front Door");
        // By name: in that order, those off the dashboard too, never those
        // that are off or aren't there.
        let some = ["store", "attic", "porch", "../config", "none"].map(String::from);
        assert_eq!(names(&cameras(&config, &some).unwrap()), ["store", "porch"]);
        assert_eq!(cameras(&json!({}), &[]), None);
    }

    #[test]
    fn an_event_s_title() {
        let title = |v: Value| serde_json::from_value::<Event>(v).unwrap().title();
        let base = json!({ "id": "1.2-a", "camera": "porch", "label": "person", "start_time": 1.5 });
        let with = |k: &str, v: Value| {
            let mut e = base.clone();
            e[k] = v;
            title(e)
        };
        assert_eq!(title(base.clone()), "Person");
        assert_eq!(with("data", json!({ "top_score": 0.874, "score": 0.5 })), "Person 87%");
        assert_eq!(with("data", json!({ "score": 0.5 })), "Person 50%");
        assert_eq!(with("sub_label", json!("Alex")), "Person: Alex");
        assert_eq!(with("sub_label", json!(["Alex", 0.9])), "Person: Alex");
        assert_eq!(with("sub_label", Value::Null), "Person");
    }

    #[test]
    fn only_plain_names_go_in_a_path() {
        assert!(plain("1700000000.123456-ab12cd") && plain("front_door-2"));
        for bad in ["", "..", ".hidden", "a/b", "a?b", "a%2e", "a b", "é"] {
            assert!(!plain(bad), "{bad}");
        }
    }
}
