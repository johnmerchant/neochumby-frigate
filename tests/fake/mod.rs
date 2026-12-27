//! A stand-in for Frigate, for the tests and examples/fake-frigate.rs: the
//! part of its HTTP API the companion uses, with cameras, events and
//! pictures all made up here.

use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use image::{ImageFormat, Rgb, RgbImage};
use serde_json::{Value, json};

/// Name, dashboard order, width and height, and the colours of its sky and
/// ground.
type Scene = (&'static str, i64, (u32, u32), [u8; 3], [u8; 3]);

const SCENES: [Scene; 6] = [
    ("front_door", 1, (1280, 720), [150, 196, 232], [120, 128, 120]),
    ("driveway", 2, (1280, 720), [236, 190, 140], [96, 96, 104]),
    ("back_garden", 3, (1280, 720), [128, 180, 220], [84, 140, 76]),
    ("garage", 4, (640, 480), [70, 74, 84], [110, 104, 96]),
    ("side_gate", 5, (1280, 720), [30, 38, 66], [44, 54, 52]),
    ("porch", 6, (1280, 720), [200, 206, 214], [150, 120, 92]),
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
                // Someone walks by the front door, and a car passes the
                // drive.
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

/// A scene: sky, ground, a house or a fence, and something `along` its way
/// from left to right, in a box if `boxed`.
fn picture(scene: &Scene, what: Option<(&str, f64)>, boxed: bool) -> RgbImage {
    let (name, _, (w, h), sky, ground) = *scene;
    let horizon = h * 55 / 100;
    let mut p = RgbImage::from_fn(w, h, |x, y| {
        let shade = |c: [u8; 3], by: u32| Rgb(c.map(|v| (u32::from(v) * by / 100).min(255) as u8));
        // A little grain, as a camera has.
        let grain = (x * 7919 + y * 104_729) % 7;
        if y < horizon { shade(sky, 70 + 40 * y / horizon + grain) } else { shade(ground, 70 + 45 * y / h + grain) }
    });
    let mut block = |x: u32, y: u32, bw: u32, bh: u32, c: [u8; 3]| {
        for y in y.min(h)..(y + bh).min(h) {
            for x in x.min(w)..(x + bw).min(w) {
                p.put_pixel(x, y, Rgb(c));
            }
        }
    };
    let (u, v) = (w / 40, h / 40);
    match name {
        "front_door" | "porch" => {
            block(24 * u, 6 * v, 14 * u, 22 * v, [176, 150, 124]);
            block(28 * u, 14 * v, 4 * u, 14 * v, [92, 46, 38]);
            block(34 * u, 11 * v, 3 * u, 5 * v, [214, 226, 236]);
        }
        "garage" => {
            for i in 0..5 {
                block(8 * u, (6 + 5 * i) * v, 24 * u, 4 * v, [150, 152, 158]);
            }
        }
        _ => {
            for i in 0..14 {
                block((1 + 3 * i) * u, 14 * v, 2 * u, 9 * v, [134, 106, 78]);
            }
        }
    }
    if let Some((label, along)) = what {
        let x = (f64::from(w) * (0.04 + 0.8 * along)) as u32;
        let (y, bw, bh) = match label {
            "person" => {
                block(x + u, 17 * v, 2 * u, 3 * v, [224, 180, 150]);
                block(x, 20 * v, 4 * u, 9 * v, [196, 52, 48]);
                block(x + u / 2, 29 * v, u, 7 * v, [40, 48, 92]);
                block(x + 5 * u / 2, 29 * v, u, 7 * v, [40, 48, 92]);
                (16, 4, 21)
            }
            "car" => {
                block(x + 2 * u, 22 * v, 5 * u, 4 * v, [170, 200, 214]);
                block(x, 26 * v, 9 * u, 5 * v, [36, 92, 170]);
                block(x + u, 30 * v, 2 * u, 3 * v, [24, 24, 26]);
                block(x + 6 * u, 30 * v, 2 * u, 3 * v, [24, 24, 26]);
                (21, 9, 13)
            }
            _ => {
                block(x, 28 * v, 4 * u, 3 * v, [128, 84, 48]);
                block(x + 3 * u, 25 * v, 2 * u, 3 * v, [128, 84, 48]);
                block(x, 31 * v, u / 2, 3 * v, [98, 62, 36]);
                block(x + 3 * u, 31 * v, u / 2, 3 * v, [98, 62, 36]);
                (24, 5, 11)
            }
        };
        if boxed {
            let (x, y, bw, bh, t) = (x.saturating_sub(u / 2), y * v, bw * u + u, bh * v, h / 120);
            let c = [80, 230, 90];
            block(x, y, bw, t, c);
            block(x, y + bh, bw, t, c);
            block(x, y, t, bh, c);
            block(x + bw, y, t, bh, c);
        }
    }
    p
}
