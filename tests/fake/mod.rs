//! A stand-in for Frigate, for the tests and examples/fake-frigate.rs: the
//! part of its HTTP API the companion uses, with cameras, events and
//! pictures all made up here.

use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use image::{ImageFormat, Rgb, RgbImage};
use serde_json::{Value, json};

/// Name, dashboard order, width and height, and the test pattern it shows.
type Scene = (&'static str, i64, (u32, u32), Pattern);

#[derive(Clone, Copy)]
enum Pattern {
    Bars,
    Crosshatch,
    Greys,
    Rings,
    Checks,
    Ramps,
}

const SCENES: [Scene; 6] = [
    ("front_door", 1, (1280, 720), Pattern::Bars),
    ("driveway", 2, (1280, 720), Pattern::Crosshatch),
    ("back_garden", 3, (1280, 720), Pattern::Rings),
    ("garage", 4, (640, 480), Pattern::Greys),
    ("side_gate", 5, (1280, 720), Pattern::Checks),
    ("porch", 6, (1280, 720), Pattern::Ramps),
];

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64()
}

/// What the stand-in does, for a test to change as it runs.
pub struct State {
    /// The login it asks for, if any.
    pub login: Option<(String, String)>,
    /// The session cookie's value it takes now.
    pub session: u32,
    /// Newest last.
    pub events: Vec<Value>,
    /// Cameras that show the last picture they had.
    pub offline: Vec<&'static str>,
    /// Every request, as `METHOD path?query`.
    pub asked: Vec<String>,
    /// Answers everything with this status instead, if set.
    pub broken: Option<u16>,
}

impl State {
    pub fn detect(&mut self, camera: &str, label: &str, score: f64, ago: f64) {
        let t = now() - ago;
        let id = format!("{t:.6}-{}{}", &label[..2], self.events.len());
        self.events.push(json!({
            "id": id, "camera": camera, "label": label, "sub_label": null,
            "start_time": t, "end_time": t + 8.0, "has_snapshot": true, "has_clip": true,
            "zones": [], "data": { "top_score": score, "score": score },
        }));
        self.events.sort_by(|a, b| a["start_time"].as_f64().unwrap().total_cmp(&b["start_time"].as_f64().unwrap()));
    }
}

#[derive(Clone)]
pub struct Fake {
    pub address: SocketAddr,
    state: Arc<Mutex<State>>,
}

/// What a server speaks TLS with, if it does.
pub type Tls = Option<Arc<rustls::ServerConfig>>;

impl Fake {
    /// Listens on `address`, always 127.0.0.1, and serves on threads of its
    /// own from then on.
    pub fn start(port: u16, tls: Tls) -> Fake {
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        let state =
            State { login: None, session: 1, events: Vec::new(), offline: Vec::new(), asked: Vec::new(), broken: None };
        let fake = Fake { address: listener.local_addr().unwrap(), state: Arc::new(Mutex::new(state)) };
        let serving = fake.clone();
        std::thread::spawn(move || {
            for c in listener.incoming().flatten() {
                let (fake, tls) = (serving.clone(), tls.clone());
                std::thread::spawn(move || fake.connection(c, tls));
            }
        });
        fake
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn connection(&self, c: TcpStream, tls: Tls) {
        // A client that hangs up, or refuses the certificate, is its own
        // affair.
        let _ = match tls {
            None => self.serve(c),
            Some(t) => rustls::ServerConnection::new(t)
                .map_err(std::io::Error::other)
                .and_then(|s| self.serve(rustls::StreamOwned::new(s, c))),
        };
    }

    fn serve<S: Read + Write>(&self, s: S) -> std::io::Result<()> {
        let mut s = BufReader::new(s);
        loop {
            let mut line = String::new();
            if s.read_line(&mut line)? == 0 {
                return Ok(());
            }
            let mut words = line.split_whitespace();
            let (method, target) = (words.next().unwrap_or("").to_string(), words.next().unwrap_or("").to_string());
            let (mut cookie, mut length) = (String::new(), 0);
            loop {
                let mut h = String::new();
                s.read_line(&mut h)?;
                let Some((k, v)) = h.trim().split_once(':') else { break };
                match k.to_ascii_lowercase().as_str() {
                    "cookie" => cookie = v.trim().into(),
                    "content-length" => length = v.trim().parse().unwrap_or(0),
                    _ => {}
                }
            }
            let mut body = vec![0; length];
            s.read_exact(&mut body)?;
            let r = self.reply(&method, &target, &cookie, &body);
            let head = format!(
                "HTTP/1.1 {} X\r\nContent-Type: {}\r\nContent-Length: {}\r\n{}\r\n",
                r.status,
                r.kind,
                r.body.len(),
                r.headers
            );
            s.get_mut().write_all(head.as_bytes())?;
            s.get_mut().write_all(&r.body)?;
            s.get_mut().flush()?;
        }
    }

    fn reply(&self, method: &str, target: &str, cookie: &str, body: &[u8]) -> Reply {
        let mut state = self.state();
        state.asked.push(format!("{method} {target}"));
        if let Some(status) = state.broken {
            return Reply::status(status);
        }
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if let Some((user, password)) = &state.login {
            if (method, path) == ("POST", "/api/login") {
                let sent: Value = serde_json::from_slice(body).unwrap_or_default();
                if sent["user"] != json!(user) || sent["password"] != json!(password) {
                    return Reply::status(401);
                }
                let mut r = Reply::status(200);
                r.headers = format!("Set-Cookie: frigate_token={}; HttpOnly; Path=/\r\n", state.session);
                return r;
            }
            if cookie != format!("frigate_token={}", state.session) {
                return Reply::status(401);
            }
        }
        if method != "GET" {
            return Reply::status(405);
        }
        let query = |k: &str| -> Option<String> {
            let v = query.split('&').filter_map(|p| p.split_once('=')).find(|(n, _)| *n == k)?.1;
            Some(v.replace("%2C", ",").replace("%20", " ").replace('+', " "))
        };
        let height = query("height").and_then(|h| h.parse().ok());
        let parts: Vec<&str> = path.split('/').skip(1).collect();
        match parts[..] {
            ["api", "config"] => Reply::json(&config()),
            ["api", "events"] => {
                let among = |k: &str, e: &Value, field: &str| {
                    query(k).is_none_or(|v| v == "all" || v.split(',').any(|v| e[field] == json!(v)))
                };
                let limit = query("limit").and_then(|l| l.parse().ok()).unwrap_or(100);
                let events = state.events.iter().rev();
                let events = events.filter(|e| among("cameras", e, "camera") && among("labels", e, "label"));
                Reply::json(&events.take(limit).cloned().collect())
            }
            ["api", "events", id, file] => {
                let Some(e) = state.events.iter().find(|e| e["id"] == json!(id)) else { return Reply::status(404) };
                let label = e["label"].as_str().unwrap();
                let scene = scene(e["camera"].as_str().unwrap()).unwrap();
                match file {
                    "snapshot.jpg" if e["has_snapshot"] == json!(true) => {
                        Reply::jpeg(&picture(scene, Some((label, 0.45)), true), height)
                    }
                    "thumbnail.jpg" => {
                        let p = picture(scene, Some((label, 0.45)), false);
                        let (w, h) = p.dimensions();
                        let side = h * 2 / 3;
                        let x = (w * 45 / 100).saturating_sub(side / 3).min(w - side);
                        Reply::jpeg(&image::imageops::crop_imm(&p, x, h - side, side, side).to_image(), Some(175))
                    }
                    _ => Reply::status(404),
                }
            }
            ["api", camera, "latest.jpg"] => {
                let Some(scene) = scene(camera) else { return Reply::status(404) };
                let offline = state.offline.contains(&scene.0);
                // A marker crosses these, so that a live view is seen to be.
                let along = (now() % 20.0) / 20.0;
                let passing = match camera {
                    "front_door" => Some(("person", along)),
                    "driveway" => Some(("car", along)),
                    "back_garden" => Some(("dog", 1.0 - along)),
                    _ => None,
                };
                let mut r = Reply::jpeg(&picture(scene, passing.filter(|_| !offline), false), height);
                if offline {
                    r.headers = "X-Frigate-Offline: true\r\n".into();
                }
                r
            }
            _ => Reply::status(404),
        }
    }
}

struct Reply {
    status: u16,
    kind: &'static str,
    headers: String,
    body: Vec<u8>,
}

impl Reply {
    fn status(status: u16) -> Reply {
        Reply { status, kind: "text/plain", headers: String::new(), body: Vec::new() }
    }

    fn json(v: &Value) -> Reply {
        Reply { kind: "application/json", body: v.to_string().into_bytes(), ..Reply::status(200) }
    }

    fn jpeg(p: &RgbImage, height: Option<u32>) -> Reply {
        let mut out = Cursor::new(Vec::new());
        let small = height
            .map(|h| image::imageops::resize(p, p.width() * h / p.height(), h, image::imageops::FilterType::Triangle));
        small.as_ref().unwrap_or(p).write_to(&mut out, ImageFormat::Jpeg).unwrap();
        Reply { kind: "image/jpeg", body: out.into_inner(), ..Reply::status(200) }
    }
}

fn config() -> Value {
    let mut cameras = serde_json::Map::new();
    for (name, order, (w, h), ..) in SCENES {
        let ui = json!({ "order": order, "dashboard": true });
        cameras.insert(name.into(), json!({ "enabled": true, "ui": ui, "detect": { "width": w, "height": h } }));
    }
    cameras.insert("attic".into(), json!({ "enabled": false, "ui": { "order": 0 } }));
    json!({ "cameras": cameras })
}

fn scene(camera: &str) -> Option<&'static Scene> {
    SCENES.iter().find(|s| s.0 == camera)
}

/// The colour of `pattern`, `w` by `h`, at `x`, `y`.
fn pattern(pattern: Pattern, (w, h): (u32, u32), x: u32, y: u32) -> [u8; 3] {
    let level = |of: u32, all: u32| (of * 255 / all.max(1)).min(255) as u8;
    // From the middle, with the height as 2.
    let (dx, dy) = ((f64::from(x) * 2.0 - f64::from(w)) / f64::from(h), f64::from(y) * 2.0 / f64::from(h) - 1.0);
    let square = dx * dx + dy * dy;
    match pattern {
        // Seven bars at three quarters, their blues in reverse, and black,
        // white and greys under them.
        Pattern::Bars => {
            const C: u8 = 191;
            const BARS: [[u8; 3]; 7] = [[C, C, C], [C, C, 0], [0, C, C], [0, C, 0], [C, 0, C], [C, 0, 0], [0, 0, C]];
            let bar = (x * 7 / w) as usize;
            match y * 12 / h {
                0..=7 => BARS[bar],
                8 if bar.is_multiple_of(2) => BARS[6 - bar],
                8 => [16; 3],
                _ => [[0, 33, 76], [255; 3], [50, 0, 106], [16; 3], [64; 3], [128; 3], [16; 3]][bar],
            }
        }
        Pattern::Crosshatch => {
            let (step, line) = (h / 9, h / 180);
            let on_line = |v: u32, middle: u32| (v + step * 20 + line / 2 - middle) % step < line;
            let ring = (square.sqrt() - 0.85).abs() < 0.012;
            if ring || on_line(x, w / 2) || on_line(y, h / 2) { [235; 3] } else { [24, 36, 72] }
        }
        // Steps from black to white, and back under them.
        Pattern::Greys => {
            let step = x * 11 / w;
            [level(if y < h / 2 { step } else { 10 - step }, 10); 3]
        }
        // A zone plate: rings closer together the further out.
        Pattern::Rings => [(127.5 + 127.5 * (square * 24.0).cos()) as u8; 3],
        Pattern::Checks => {
            let side = h / 9;
            if (x / side + y / side).is_multiple_of(2) { [208; 3] } else { [40; 3] }
        }
        // Red, green, blue and white, each from nothing to full.
        Pattern::Ramps => {
            let v = level(x, w);
            [[v, 0, 0], [0, v, 0], [0, 0, v], [v; 3]][(y * 4 / h) as usize]
        }
    }
}

/// A scene's test pattern, with a target `along` its way from left to right
/// where `what` was detected, in a box if `boxed`.
fn picture(scene: &Scene, what: Option<(&str, f64)>, boxed: bool) -> RgbImage {
    let (_, _, (w, h), kind) = *scene;
    let mut p = RgbImage::from_fn(w, h, |x, y| Rgb(pattern(kind, (w, h), x, y)));
    let Some((label, along)) = what else { return p };
    let (u, v) = (w / 40, h / 40);
    // As tall or as wide as what it stands for.
    let (y, bw, bh) = match label {
        "person" => (14 * v, 5 * u, 22 * v),
        "car" => (20 * v, 10 * u, 13 * v),
        _ => (24 * v, 6 * u, 10 * v),
    };
    let x = (f64::from(w) * (0.02 + 0.7 * along)) as u32;
    let t = h / 120;
    for (px, py) in (y..(y + bh).min(h)).flat_map(|py| (x..(x + bw).min(w)).map(move |px| (px, py))) {
        let from = |at: u32, start: u32, size: u32| f64::from(at - start) * 2.0 / f64::from(size) - 1.0;
        let out = from(px, x, bw).hypot(from(py, y, bh));
        let edge = px < x + t || px >= x + bw - t || py < y + t || py >= y + bh - t;
        if boxed && edge {
            p.put_pixel(px, py, Rgb([80, 230, 90]));
        } else if out < 0.86 {
            p.put_pixel(
                px,
                py,
                Rgb(if ((out / 0.86 * 4.0) as u32).is_multiple_of(2) { [214, 40, 40] } else { [250; 3] }),
            );
        }
    }
    p
}
