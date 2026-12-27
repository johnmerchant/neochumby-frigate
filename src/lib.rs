//! Frigate's cameras and detections on a Chumby Classic's screen.
//!
//! Two halves. The Chumby's ([`ui`], [`view`], and `device` where there is
//! a screen) draws and takes touches. The companion (`server`), which
//! neochumbyd runs, talks to Frigate, and scales its pictures to the size
//! they are drawn at. The Chumby never learns Frigate's address or login.
//!
//! They talk in [`Frigate`]'s messages: the Chumby [`Ask`]s for one thing
//! at a time and draws it before it asks again, so its own pace sets how
//! often Frigate is asked.

pub mod ui;
pub mod view;

#[cfg(target_arch = "arm")]
pub mod device;
#[cfg(not(target_arch = "arm"))]
pub mod server;

use neochumby_proto::channel::Channel;
use serde::{Deserialize, Serialize};

/// The most a picture's [`Answer::Rows`] carries: a frame holds just under
/// 64 KiB.
pub const CHUNK: usize = 48 * 1024;

/// A picture to ask for: a camera by its place in [`Answer::Cameras`], or a
/// detection by its [`Event::id`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum What {
    /// A camera now, for the grid.
    Tile(u8),
    /// A camera now, as large as the screen shows one.
    Live(u8),
    /// A detection's thumbnail.
    Thumb(u32),
    /// A detection's snapshot.
    Snapshot(u32),
}

impl What {
    /// The box the picture is scaled to fit, in pixels.
    pub const fn size(self) -> (u16, u16) {
        match self {
            What::Tile(_) => (160, 90),
            What::Live(_) | What::Snapshot(_) => (320, 180),
            What::Thumb(_) => (64, 48),
        }
    }
}

/// The Chumby, to the companion. Each has one [`Answer`], but
/// [`Ask::Watch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ask {
    /// The cameras, read afresh with the settings.
    Cameras,
    /// The latest detections.
    Events,
    Picture(What),
    /// Say when something the settings' `notify` names is detected.
    Watch,
}

/// A detection: what Frigate calls an event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// The companion's number for it, good while the companion runs.
    pub id: u32,
    /// What it was, and how sure Frigate is: `Person 87%`.
    pub label: String,
    /// The camera's name, as shown.
    pub camera: String,
    /// Its place in [`Answer::Cameras`], if it is still there.
    pub place: Option<u8>,
    /// When it began, in the server's time zone.
    pub when: String,
}

/// Why there is nothing to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Problem {
    /// The settings are missing, or wrong: what to do.
    Setup(String),
    /// Nothing answers at Frigate's address.
    Unreachable,
    /// Its certificate isn't one the settings trust.
    Certificate,
    /// It wants a login, or refused the one in the settings.
    Login,
    /// It answered with this HTTP status, or 0 for something that made no
    /// sense.
    Failed(u16),
    /// The link to neochumbyd, or the companion, has gone. The Chumby's own.
    Link,
}

impl Problem {
    pub fn title(&self) -> &'static str {
        match self {
            Problem::Setup(_) => "Not set up",
            Problem::Unreachable => "No answer from Frigate",
            Problem::Certificate => "Certificate not trusted",
            Problem::Login => "Not logged in to Frigate",
            Problem::Failed(_) => "Frigate had an error",
            Problem::Link => "Connection lost",
        }
    }

    /// More, for the whole screen: lines of at most 44 characters.
    pub fn detail(&self) -> String {
        match self {
            Problem::Setup(what) => what.clone(),
            Problem::Unreachable => "Is it running? Trying again.".into(),
            Problem::Certificate => "neochumbyd's log says what to set.".into(),
            Problem::Login => "Check user and password in the settings.".into(),
            Problem::Failed(0) => "Its answer made no sense. Trying again.".into(),
            Problem::Failed(status) => format!("HTTP status {status}. Trying again."),
            Problem::Link => "No companion on neochumbyd. Trying again.".into(),
        }
    }
}

/// The companion, to the Chumby.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    Cameras {
        names: Vec<String>,
        /// What `notify` names, if it was detected just now.
        alert: Option<Event>,
    },
    /// Newest first.
    Events(Vec<Event>),
    /// A picture, or none (0 by 0) if Frigate has none. Its pixels follow
    /// in [`Answer::Rows`].
    Picture {
        what: What,
        width: u16,
        height: u16,
        /// When it was taken, for a camera; or that the camera is offline.
        note: String,
    },
    /// More of the last picture: RGB565, little-endian, top row first.
    Rows(Vec<u8>),
    Problem(Problem),
    /// To [`Ask::Watch`]: whether the settings name anything to watch for.
    Watching(bool),
    /// While watching: something was detected.
    Notice,
}

/// The app's channel: what its halves send each other.
pub struct Frigate;

impl Channel for Frigate {
    type ToCompanion = Ask;
    type ToApp = Answer;
}

/// A picture as it is drawn: RGB565, little-endian, top row first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u8>,
}

/// A picture on its way: [`Answer::Picture`], then its rows.
pub struct Incoming {
    pub what: What,
    pub note: String,
    picture: Picture,
}

impl Incoming {
    /// None if it is larger than what was asked for.
    pub fn new(what: What, width: u16, height: u16, note: String) -> Option<Incoming> {
        let (w, h) = what.size();
        (width <= w && height <= h).then(|| {
            let pixels = Vec::with_capacity(usize::from(width) * usize::from(height) * 2);
            Incoming { what, note, picture: Picture { width, height, pixels } }
        })
    }

    fn bytes(&self) -> usize {
        usize::from(self.picture.width) * usize::from(self.picture.height) * 2
    }

    /// Adds rows; false if they are more than the picture has.
    pub fn rows(&mut self, b: &[u8]) -> bool {
        let fits = self.picture.pixels.len() + b.len() <= self.bytes();
        if fits {
            self.picture.pixels.extend_from_slice(b);
        }
        fits
    }

    pub fn complete(&self) -> bool {
        self.picture.pixels.len() == self.bytes()
    }

    /// The picture, or None if Frigate had none.
    pub fn finish(self) -> Option<Picture> {
        (!self.picture.pixels.is_empty()).then_some(self.picture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neochumby_proto::channel::encode;
    use neochumby_proto::frame::MAX_FRAME;

    #[test]
    fn a_chunk_fits_a_frame() {
        assert!(encode(&Answer::Rows(vec![0xff; CHUNK])).unwrap().len() <= MAX_FRAME);
    }

    #[test]
    fn a_picture_comes_in_rows() {
        let mut p = Incoming::new(What::Thumb(7), 4, 2, String::new()).unwrap();
        assert!(!p.complete());
        assert!(p.rows(&[1; 10]) && !p.complete());
        assert!(p.rows(&[2; 6]) && p.complete());
        assert!(!p.rows(&[3]));
        assert_eq!(p.finish().unwrap().pixels.len(), 16);
    }

    #[test]
    fn no_picture_is_complete_at_once() {
        let p = Incoming::new(What::Live(0), 0, 0, String::new()).unwrap();
        assert!(p.complete());
        assert_eq!(p.finish(), None);
    }

    #[test]
    fn a_picture_too_large_is_refused() {
        assert!(Incoming::new(What::Tile(0), 161, 90, String::new()).is_none());
        assert!(Incoming::new(What::Live(0), 320, 181, String::new()).is_none());
    }

    #[test]
    fn details_fit_the_screen() {
        for p in [Problem::Unreachable, Problem::Certificate, Problem::Login, Problem::Failed(503), Problem::Link] {
            assert!(p.detail().len() <= 44, "{}", p.detail());
        }
    }
}
