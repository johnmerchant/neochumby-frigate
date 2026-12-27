//! The companion: Frigate's client, on the server. It answers what its
//! Chumby asks (one [`Ask`] at a time), or watches for detections, and ends
//! when its stdin does.
//!
//! From neochumbyd's environment: `NEOCHUMBY_CHUMBY`, the Chumby's name, and
//! `NEOCHUMBY_STATE`, the app's own directory, which has the
//! [`settings`].

pub mod client;
pub mod picture;
pub mod settings;
pub mod tls;

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use neochumby_proto::channel::{self, Outgoing};
use neochumby_proto::valid_name;

use crate::{Answer, Ask, CHUNK, Event, Frigate, Problem, What};
use client::{Camera, Client};

/// How many detections are listed.
const LISTED: usize = 24;
/// How many detections' numbers are remembered: many lists' worth.
const REMEMBERED: usize = 500;
/// How often Frigate is asked, while watching.
const WATCH_EVERY: Duration = Duration::from_secs(10);
/// Something detected this recently, in seconds, is news to an app that is
/// just opening.
const NEWS: f64 = 45.0;
/// Something that began longer ago than this, in seconds, isn't worth
/// opening the app for: the watcher was out of touch.
const STALE: f64 = 300.0;
/// The app is opened at most this often.
const QUIET: Duration = Duration::from_secs(60);

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// When `t` was, as seen at `now`: the time, with the day if it was
/// another.
fn when(t: f64, now: f64, tz: &TimeZone) -> String {
    let local = |t: f64| Timestamp::from_second(t as i64).map(|t| t.to_zoned_datetime(tz.clone()));
    let (Ok(at), Ok(today)) = (local(t), local(now)) else { return String::new() };
    let format = if at.date() == today.date() {
        "%H:%M"
    } else if (0.0..6.0 * 86400.0).contains(&(now - t)) {
        "%a %H:%M"
    } else {
        "%d %b %H:%M"
    };
    at.strftime(format).to_string()
}

/// One Chumby's side of the companion.
pub struct Server {
    dir: PathBuf,
    chumby: String,
    tz: TimeZone,
    client: Option<Client>,
    cameras: Vec<Camera>,
    /// Frigate's names for the detections the Chumby was told of, by the
    /// numbers it knows them by. It can ask for no others.
    told: VecDeque<(u32, String)>,
    next: u32,
}

impl Server {
    pub fn new(dir: PathBuf, chumby: String) -> Server {
        Server {
            dir,
            chumby,
            tz: TimeZone::system(),
            client: None,
            cameras: Vec::new(),
            told: VecDeque::new(),
            next: 0,
        }
    }

    /// Reads the settings, and starts again if they have changed.
    fn settle(&mut self) -> Result<(), Problem> {
        let new = settings::read(&self.dir, &self.chumby).map_err(Problem::Setup)?;
        if self.client.as_ref().is_none_or(|c| *c.settings() != new) {
            self.client = None;
            self.cameras.clear();
            self.client = Some(Client::new(new)?);
        }
        Ok(())
    }

    fn client(&mut self) -> Result<&mut Client, Problem> {
        if self.client.is_none() {
            self.settle()?;
        }
        self.client.as_mut().ok_or(Problem::Failed(0))
    }

    /// `e`, as the Chumby is told of it.
    fn tell(&mut self, e: &client::Event) -> Event {
        let id = match self.told.iter().find(|(_, name)| *name == e.id) {
            Some((id, _)) => *id,
            None => {
                self.next = self.next.wrapping_add(1);
                self.told.push_back((self.next, e.id.clone()));
                if self.told.len() > REMEMBERED {
                    self.told.pop_front();
                }
                self.next
            }
        };
        let place = self.cameras.iter().position(|c| c.name == e.camera);
        Event {
            id,
            label: e.title(),
            camera: place.map_or_else(|| e.camera.clone(), |i| self.cameras[i].title.clone()),
            place: place.and_then(|i| u8::try_from(i).ok()),
            when: when(e.start_time, now(), &self.tz),
        }
    }

    fn cameras(&mut self) -> Result<Answer, Problem> {
        self.settle()?;
        let client = self.client()?;
        let cameras = client.cameras()?;
        let notify = client.settings().notify.clone();
        // The cameras are the answer; without the news, there is none.
        let news = if notify.is_empty() { None } else { newest(client, &cameras, &notify).unwrap_or(None) };
        self.cameras = cameras;
        let alert = news.filter(|e| now() - e.start_time < NEWS).map(|e| self.tell(&e));
        Ok(Answer::Cameras { names: self.cameras.iter().map(|c| c.title.clone()).collect(), alert })
    }

    fn events(&mut self) -> Result<Answer, Problem> {
        let cameras = self.cameras.clone();
        let client = self.client()?;
        let labels = client.settings().labels.clone();
        let events = client.events(&cameras, &labels, LISTED)?;
        Ok(Answer::Events(events.iter().map(|e| self.tell(e)).collect()))
    }

    /// The picture's header, and its pixels.
    fn picture(&mut self, what: What) -> Result<(Answer, Vec<u8>), Problem> {
        let height = what.size().1;
        let mut note = String::new();
        let jpeg = match what {
            What::Tile(i) | What::Live(i) => {
                let camera = self.cameras.get(usize::from(i)).map(|c| c.name.clone());
                let j = camera.map(|c| self.client()?.latest(&c, height)).transpose()?.flatten();
                note = match &j {
                    Some(j) if j.offline => "OFFLINE".into(),
                    _ => Timestamp::now().to_zoned_datetime(self.tz.clone()).strftime("%H:%M:%S").to_string(),
                };
                j
            }
            What::Thumb(id) | What::Snapshot(id) => {
                let event = self.told.iter().find(|(n, _)| *n == id).map(|(_, name)| name.clone());
                let get = |e: String| match what {
                    What::Thumb(_) => self.client()?.thumbnail(&e),
                    _ => self.client()?.snapshot(&e, height),
                };
                event.map(get).transpose()?.flatten()
            }
        };
        let (width, height, pixels) = jpeg
            .and_then(|j| picture::scaled(&j.bytes, what.size()))
            .map_or((0, 0, Vec::new()), |p| (p.width, p.height, p.pixels));
        Ok((Answer::Picture { what, width, height, note }, pixels))
    }

    /// The answer to `ask`, in as many messages as it takes.
    pub fn answer(&mut self, ask: &Ask) -> Vec<Answer> {
        let r = match ask {
            Ask::Cameras => self.cameras().map(|a| (a, Vec::new())),
            Ask::Events => self.events().map(|a| (a, Vec::new())),
            Ask::Picture(what) => self.picture(*what),
            // `watch`'s.
            Ask::Watch => return Vec::new(),
        };
        match r {
            Ok((first, pixels)) => {
                let rows = pixels.chunks(CHUNK).map(|c| Answer::Rows(c.to_vec()));
                std::iter::once(first).chain(rows).collect()
            }
            Err(p) => vec![Answer::Problem(p)],
        }
    }

    /// The start of the newest thing `notify` names; None if the settings
    /// name nothing to watch for.
    fn look(&mut self) -> Result<Option<f64>, Problem> {
        self.settle()?;
        if self.client()?.settings().notify.is_empty() {
            return Ok(None);
        }
        if self.cameras.is_empty() {
            self.cameras = self.client()?.cameras()?;
        }
        let cameras = self.cameras.clone();
        let client = self.client()?;
        let notify = client.settings().notify.clone();
        Ok(Some(newest(client, &cameras, &notify)?.map_or(0.0, |e| e.start_time)))
    }
}

fn newest(client: &mut Client, cameras: &[Camera], labels: &[String]) -> Result<Option<client::Event>, Problem> {
    Ok(client.events(cameras, labels, 1)?.into_iter().next())
}

/// Whether what began at `t` is news, by the newest seen before.
fn is_news(t: f64, seen: f64, now: f64) -> bool {
    t > seen && now - t < STALE
}

/// Says when something new is detected, until the Chumby goes, or the
/// settings name nothing to watch for.
fn watch(server: &mut Server, asks: &Receiver<Ask>, out: &mut Outgoing<Frigate>) -> io::Result<()> {
    let mut seen = None;
    let mut quiet_until = 0.0;
    let mut trouble = None;
    loop {
        match server.look() {
            Ok(None) => return out.send(&Answer::Watching(false)),
            Ok(Some(t)) => {
                if trouble.take().is_some() {
                    eprintln!("neochumby-frigate: watching again");
                }
                match seen {
                    // What there is at first isn't news.
                    None => out.send(&Answer::Watching(true))?,
                    Some(before) if is_news(t, before, now()) && now() >= quiet_until => {
                        quiet_until = now() + QUIET.as_secs_f64();
                        out.send(&Answer::Notice)?;
                    }
                    Some(_) => {}
                }
                seen = Some(seen.unwrap_or(0.0).max(t));
            }
            Err(p) => {
                // Once, not every ten seconds.
                if trouble.as_ref() != Some(&p) {
                    eprintln!("neochumby-frigate: watching: {}", p.title());
                    trouble = Some(p);
                }
            }
        }
        match asks.recv_timeout(WATCH_EVERY) {
            Err(RecvTimeoutError::Timeout) | Ok(_) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

/// Runs the companion, on its stdin and stdout.
pub fn run() -> io::Result<()> {
    let chumby = std::env::var("NEOCHUMBY_CHUMBY")
        .ok()
        .filter(|n| valid_name(n))
        .ok_or_else(|| io::Error::other("no NEOCHUMBY_CHUMBY"))?;
    let dir = std::env::var_os("NEOCHUMBY_STATE").ok_or_else(|| io::Error::other("no NEOCHUMBY_STATE"))?;
    let mut server = Server::new(dir.into(), chumby);

    let (mut from_chumby, mut out) = channel::stdio::<Frigate>();
    let (tx, asks) = mpsc::channel();
    // On a thread of its own, so that a watch ends as soon as the Chumby
    // goes.
    std::thread::spawn(move || {
        loop {
            match from_chumby.recv() {
                Ok(Some(ask)) => {
                    if tx.send(ask).is_err() {
                        return;
                    }
                }
                Ok(None) => return,
                Err(e) => return eprintln!("neochumby-frigate: from the Chumby: {e}"),
            }
        }
    });
    while let Ok(ask) = asks.recv() {
        if ask == Ask::Watch {
            watch(&mut server, &asks, &mut out)?;
            continue;
        }
        for a in server.answer(&ask) {
            out.send(&a)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_say_as_much_as_they_need() {
        let tz = TimeZone::UTC;
        // Wednesday 15 November 2023, 08:00.
        let now = 1_700_035_200.0;
        assert_eq!(when(now - 600.0, now, &tz), "07:50");
        assert_eq!(when(now - 86_400.0, now, &tz), "Tue 08:00");
        assert_eq!(when(now - 30.0 * 86_400.0, now, &tz), "16 Oct 08:00");
        assert_eq!(when(f64::MAX, now, &tz), "");
    }

    #[test]
    fn news_is_new_and_recent() {
        assert!(is_news(1000.0, 900.0, 1010.0));
        assert!(!is_news(900.0, 900.0, 1010.0));
        assert!(!is_news(1000.0, 900.0, 1000.0 + STALE));
    }

    #[test]
    fn a_detection_keeps_its_number() {
        let mut s = Server::new(PathBuf::new(), "den".into());
        let e = |id: &str| -> client::Event {
            serde_json::from_value(serde_json::json!({ "id": id, "camera": "gone", "label": "cat", "start_time": 1.0 }))
                .unwrap()
        };
        let first = s.tell(&e("1.0-a"));
        assert_ne!(s.tell(&e("2.0-b")).id, first.id);
        assert_eq!(s.tell(&e("1.0-a")).id, first.id);
        assert_eq!((first.camera.as_str(), first.place), ("gone", None));
        for i in 0..2 * REMEMBERED {
            s.tell(&e(&format!("{i}.5-c")));
        }
        assert_eq!(s.told.len(), REMEMBERED);
    }
}
