//! What the screen shows and what it asks for next, without a screen: the
//! time is passed in, in milliseconds, and touches, answers and drawing are
//! the caller's (`device`).

use crate::view::{self, Button};
use crate::{Answer, Ask, Event, Incoming, Picture, Problem, What};

/// Cameras on a page of the grid, and detections on a page of the list.
pub const PAGE: usize = 4;

/// How old a picture in the grid gets before it is asked for again.
const TILE_EVERY: u64 = 5_000;
/// The time between a live picture and the next, at least.
const LIVE_EVERY: u64 = 1_000;
/// How often the list's first page is brought up to date.
const LIST_EVERY: u64 = 30_000;
/// How long until something that failed is tried again.
const RETRY: u64 = 5_000;
/// And one that wants a login: only its owner can put that right.
const LOGIN_RETRY: u64 = 30_000;
/// How long an answer, or the rest of one, may take before the link is
/// taken for dead: longer than the companion waits for Frigate. A live view
/// must not stand still as if nothing moved.
const PATIENCE: u64 = 25_000;
/// How long a detection that opened the app is shown, if nobody touches it.
const ALERT_FOR: u64 = 30_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Screen {
    /// The cameras, [`PAGE`] at a time.
    Grid { page: usize },
    /// One camera.
    Live { camera: usize },
    /// The latest detections, [`PAGE`] at a time.
    List { page: usize },
    /// One detection, by its place in the list.
    Shot { event: usize },
}

/// How much of the screen has to be drawn again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Redraw {
    Nothing,
    /// The line at the top: a name, a time, a problem.
    Top,
    All,
}

pub struct Ui {
    pub screen: Screen,
    /// None until the companion has said.
    pub cameras: Option<Vec<String>>,
    pub events: Vec<Event>,
    pub problem: Option<Problem>,
    /// A camera's time, or that it is offline, by its live picture.
    pub note: String,
    redraw: Redraw,
    /// Set by the button that leaves, or by an alert left alone.
    leave: bool,
    /// When an alert left alone closes the app.
    closes: Option<u64>,
    /// While an ask hasn't been answered in full: when it was asked, or
    /// something of its answer last came.
    waiting: Option<u64>,
    incoming: Option<Incoming>,
    /// Nothing is asked before this: something failed.
    retry_at: u64,
    /// When each picture on this screen is next asked for; never again if
    /// None.
    due: [Option<u64>; PAGE],
    /// When the list is next asked for.
    events_due: Option<u64>,
}

impl Default for Ui {
    fn default() -> Ui {
        Ui::new()
    }
}

impl Ui {
    pub fn new() -> Ui {
        Ui {
            screen: Screen::Grid { page: 0 },
            cameras: None,
            events: Vec::new(),
            problem: None,
            note: String::new(),
            redraw: Redraw::All,
            leave: false,
            closes: None,
            waiting: None,
            incoming: None,
            retry_at: 0,
            due: [Some(0); PAGE],
            events_due: None,
        }
    }

    /// What to draw again, once.
    pub fn redraw(&mut self) -> Redraw {
        std::mem::replace(&mut self.redraw, Redraw::Nothing)
    }

    /// Whether to leave the app now.
    pub fn leaves(&self, now: u64) -> bool {
        self.leave || self.closes.is_some_and(|t| now >= t)
    }

    pub fn camera(&self, i: usize) -> &str {
        self.cameras.as_ref().and_then(|c| c.get(i)).map_or("", String::as_str)
    }

    /// How many pages `n` things take, at least one.
    fn pages(n: usize) -> usize {
        n.div_ceil(PAGE).max(1)
    }

    fn count(&self) -> usize {
        self.cameras.as_ref().map_or(0, Vec::len)
    }

    /// The buttons along the bottom.
    pub fn buttons(&self) -> Vec<Button> {
        use Button::*;
        match self.screen {
            _ if self.cameras.is_none() => vec![Home],
            Screen::Grid { .. } if Self::pages(self.count()) > 1 => vec![Home, Previous, Next, Events],
            Screen::Grid { .. } => vec![Home, Events],
            Screen::Live { .. } if self.count() > 1 => vec![Back, Previous, Next],
            Screen::Live { .. } => vec![Back],
            Screen::List { .. } if Self::pages(self.events.len()) > 1 => vec![Back, Previous, Next],
            Screen::List { .. } => vec![Back],
            Screen::Shot { event } => {
                let live = self.events.get(event).is_some_and(|e| e.place.is_some());
                let mut b = vec![Back, Previous, Next];
                if live {
                    b.push(Live);
                }
                b
            }
        }
    }

    /// The pictures on this screen, by their place on it.
    fn pictures(&self) -> [Option<What>; PAGE] {
        let mut p = [None; PAGE];
        match self.screen {
            Screen::Grid { page } => {
                for (i, slot) in p.iter_mut().enumerate() {
                    let camera = page * PAGE + i;
                    *slot = (camera < self.count()).then_some(What::Tile(camera as u8));
                }
            }
            Screen::Live { camera } => p[0] = Some(What::Live(camera as u8)),
            Screen::List { page } => {
                for (i, slot) in p.iter_mut().enumerate() {
                    *slot = self.events.get(page * PAGE + i).map(|e| What::Thumb(e.id));
                }
            }
            Screen::Shot { event } => p[0] = self.events.get(event).map(|e| What::Snapshot(e.id)),
        }
        p
    }

    fn show(&mut self, screen: Screen) {
        if matches!(screen, Screen::List { .. }) && !matches!(self.screen, Screen::List { .. }) {
            self.events_due = Some(0);
        }
        self.screen = screen;
        self.note.clear();
        self.wipe();
    }

    /// Everything is drawn again, its pictures too.
    fn wipe(&mut self) {
        self.due = [Some(0); PAGE];
        self.redraw = Redraw::All;
    }

    fn set_problem(&mut self, p: Option<Problem>) {
        if self.problem == p {
            return;
        }
        self.problem = p;
        // By one picture, the problem has the line at the top to itself.
        // Elsewhere it covers part of the pictures.
        match self.screen {
            Screen::Live { .. } | Screen::Shot { .. } if self.cameras.is_some() => {
                self.redraw = self.redraw.max(Redraw::Top);
            }
            _ => self.wipe(),
        }
    }

    /// A finger went down at (x, y).
    pub fn touch(&mut self, x: i32, y: i32) {
        self.closes = None;
        if let Some(b) = view::button_at(&self.buttons(), x, y) {
            self.press(b);
            return;
        }
        if self.cameras.is_none() {
            return;
        }
        match self.screen {
            Screen::Grid { page } => {
                if let Some(i) = view::tile_at(x, y).map(|i| page * PAGE + i)
                    && i < self.count()
                {
                    self.show(Screen::Live { camera: i });
                }
            }
            Screen::List { page } => {
                if let Some(i) = view::row_at(y).map(|i| page * PAGE + i)
                    && i < self.events.len()
                {
                    self.show(Screen::Shot { event: i });
                }
            }
            Screen::Live { .. } | Screen::Shot { .. } => {}
        }
    }

    fn press(&mut self, b: Button) {
        /// The place `by` along from `i` of `n`, round the ends.
        fn turn(i: usize, by: isize, n: usize) -> usize {
            (i as isize + by).rem_euclid(n.max(1) as isize) as usize
        }
        let by = if b == Button::Next { 1 } else { -1 };
        match (b, self.screen.clone()) {
            (Button::Home, _) => self.leave = true,
            (Button::Events, _) => self.show(Screen::List { page: 0 }),
            (Button::Live, Screen::Shot { event }) => {
                if let Some(camera) = self.events.get(event).and_then(|e| e.place) {
                    self.show(Screen::Live { camera: camera.into() });
                }
            }
            (Button::Back, Screen::Live { camera }) => self.show(Screen::Grid { page: camera / PAGE }),
            (Button::Back, Screen::Shot { event }) => self.show(Screen::List { page: event / PAGE }),
            (Button::Back, _) => self.show(Screen::Grid { page: 0 }),
            (_, Screen::Grid { page }) => {
                self.show(Screen::Grid { page: turn(page, by, Self::pages(self.count())) });
            }
            (_, Screen::Live { camera }) => self.show(Screen::Live { camera: turn(camera, by, self.count()) }),
            (_, Screen::List { page }) => {
                self.show(Screen::List { page: turn(page, by, Self::pages(self.events.len())) });
            }
            // Next is the one before it in time: the list is newest first.
            (_, Screen::Shot { event }) => self.show(Screen::Shot { event: turn(event, by, self.events.len()) }),
        }
    }

    /// What to ask the companion now, if anything.
    pub fn ask(&mut self, now: u64) -> Option<Ask> {
        if self.waiting.is_some() || now < self.retry_at {
            return None;
        }
        let ask = if self.cameras.is_none() {
            Ask::Cameras
        } else if matches!(self.screen, Screen::List { .. }) && self.events_due.is_some_and(|t| now >= t) {
            Ask::Events
        } else {
            let pictures = self.pictures();
            let (_, what) = (0..PAGE)
                .filter_map(|i| Some((self.due[i]?, pictures[i]?)))
                .filter(|(t, _)| now >= *t)
                .min_by_key(|(t, _)| *t)?;
            Ask::Picture(what)
        };
        self.waiting = Some(now);
        Some(ask)
    }

    /// Whether an answer is so late that the link has to be opened again,
    /// which is then shown as lost.
    pub fn overdue(&mut self, now: u64) -> bool {
        let late = self.waiting.is_some_and(|t| now >= t + PATIENCE);
        if late {
            self.failed(Problem::Link, now);
        }
        late
    }

    /// The companion's answer. A picture that is complete, and still wanted,
    /// is returned with its place on the screen.
    pub fn answer(&mut self, a: Answer, now: u64) -> Option<(What, usize, Option<Picture>)> {
        match a {
            Answer::Cameras { names, alert } => {
                self.waiting = None;
                self.problem = None;
                self.cameras = Some(names);
                self.wipe();
                if let Some(e) = alert {
                    self.events = vec![e];
                    self.show(Screen::Shot { event: 0 });
                    self.closes = Some(now + ALERT_FOR);
                }
                None
            }
            Answer::Events(events) => {
                self.waiting = None;
                self.set_problem(None);
                self.events_due = Some(now + LIST_EVERY);
                // The page being looked at stays as it is, unless it's the
                // first, or it has gone.
                if let Screen::List { page } = self.screen
                    && events != self.events
                    && (page == 0 || self.events.is_empty() || page >= Self::pages(events.len()))
                {
                    self.events = events;
                    self.screen = Screen::List { page: page.min(Self::pages(self.events.len()) - 1) };
                    self.wipe();
                } else if self.redraw == Redraw::Nothing && self.events.is_empty() {
                    self.redraw = Redraw::All;
                }
                None
            }
            Answer::Picture { what, width, height, note } => {
                self.incoming = Incoming::new(what, width, height, note);
                if self.incoming.is_none() {
                    self.failed(Problem::Failed(0), now);
                }
                self.arrived(now)
            }
            Answer::Rows(b) => {
                if !self.incoming.as_mut()?.rows(&b) {
                    self.incoming = None;
                    self.failed(Problem::Failed(0), now);
                }
                self.arrived(now)
            }
            Answer::Problem(p) => {
                self.failed(p, now);
                None
            }
            Answer::Watching(_) | Answer::Notice => None,
        }
    }

    fn arrived(&mut self, now: u64) -> Option<(What, usize, Option<Picture>)> {
        if !self.incoming.as_ref()?.complete() {
            self.waiting = Some(now);
            return None;
        }
        let p = self.incoming.take()?;
        self.waiting = None;
        // Before the picture's place is looked up: this may wipe the screen.
        self.set_problem(None);
        let i = self.pictures().iter().position(|w| *w == Some(p.what))?;
        self.due[i] = match p.what {
            What::Tile(_) => Some(now + TILE_EVERY),
            What::Live(_) => Some(now + LIVE_EVERY),
            What::Thumb(_) | What::Snapshot(_) => None,
        };
        if matches!(p.what, What::Live(_)) && self.note != p.note {
            self.note.clone_from(&p.note);
            self.redraw = self.redraw.max(Redraw::Top);
        }
        Some((p.what, i, p.finish()))
    }

    fn failed(&mut self, p: Problem, now: u64) {
        self.waiting = None;
        self.incoming = None;
        self.retry_at = now + if p == Problem::Login { LOGIN_RETRY } else { RETRY };
        // The next companion has its own numbers for detections, and may
        // have other cameras.
        if p == Problem::Link {
            self.lost();
        }
        self.set_problem(Some(p));
    }

    /// The companion has gone, and with it what it said.
    fn lost(&mut self) {
        self.cameras = None;
        self.events.clear();
        self.screen = Screen::Grid { page: 0 };
        self.closes = None;
        self.wipe();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: u32) -> Event {
        Event {
            id,
            label: "Person 87%".into(),
            camera: "Porch".into(),
            place: Some(1),
            when: "12:0".to_string() + &id.to_string(),
        }
    }

    fn with(cameras: usize) -> Ui {
        let mut ui = Ui::new();
        assert_eq!(ui.ask(0), Some(Ask::Cameras));
        let names = (0..cameras).map(|i| format!("Camera {i}")).collect();
        ui.answer(Answer::Cameras { names, alert: None }, 0);
        ui
    }

    /// Answers a picture, in full.
    fn picture(ui: &mut Ui, what: What, now: u64) -> Option<(What, usize, Option<Picture>)> {
        let a = Answer::Picture { what, width: 2, height: 1, note: format!("at {now}") };
        assert_eq!(ui.answer(a, now), None);
        ui.answer(Answer::Rows(vec![0; 4]), now)
    }

    /// Presses a button that has to be there.
    fn press(ui: &mut Ui, b: Button) {
        assert!(ui.buttons().contains(&b), "{b:?} isn't one of {:?}", ui.buttons());
        ui.press(b);
    }

    #[test]
    fn one_thing_is_asked_for_at_a_time() {
        let mut ui = with(2);
        assert_eq!(ui.ask(0), Some(Ask::Picture(What::Tile(0))));
        assert_eq!(ui.ask(0), None);
        assert_eq!(picture(&mut ui, What::Tile(0), 100).unwrap().1, 0);
        assert_eq!(ui.ask(100), Some(Ask::Picture(What::Tile(1))));
        assert_eq!(picture(&mut ui, What::Tile(1), 200).unwrap().1, 1);
        // Both are here: nothing until the first is old.
        assert_eq!(ui.ask(300), None);
        assert_eq!(ui.ask(100 + TILE_EVERY), Some(Ask::Picture(What::Tile(0))));
    }

    #[test]
    fn a_picture_no_longer_wanted_isn_t_drawn() {
        let mut ui = with(2);
        assert_eq!(ui.ask(0), Some(Ask::Picture(What::Tile(0))));
        ui.touch(200, 50);
        assert_eq!(ui.screen, Screen::Live { camera: 1 });
        assert_eq!(picture(&mut ui, What::Tile(0), 100), None);
        assert_eq!(ui.ask(100), Some(Ask::Picture(What::Live(1))));
        assert!(picture(&mut ui, What::Live(1), 200).is_some());
        assert_eq!(ui.note, "at 200");
        assert_eq!(ui.ask(200), None);
        assert_eq!(ui.ask(200 + LIVE_EVERY), Some(Ask::Picture(What::Live(1))));
    }

    #[test]
    fn next_and_previous_go_round() {
        let mut ui = with(6);
        press(&mut ui, Button::Next);
        assert_eq!(ui.screen, Screen::Grid { page: 1 });
        press(&mut ui, Button::Next);
        assert_eq!(ui.screen, Screen::Grid { page: 0 });
        ui.touch(10, 10);
        press(&mut ui, Button::Previous);
        assert_eq!(ui.screen, Screen::Live { camera: 5 });
        // Back to the page it is on.
        press(&mut ui, Button::Back);
        assert_eq!(ui.screen, Screen::Grid { page: 1 });
    }

    #[test]
    fn detections_are_listed_then_shown() {
        let mut ui = with(2);
        press(&mut ui, Button::Events);
        assert_eq!(ui.ask(0), Some(Ask::Events));
        ui.answer(Answer::Events((0..6).map(event).collect()), 0);
        assert_eq!(ui.ask(0), Some(Ask::Picture(What::Thumb(0))));
        picture(&mut ui, What::Thumb(0), 0);
        ui.touch(100, 60);
        assert_eq!(ui.screen, Screen::Shot { event: 1 });
        assert_eq!(ui.ask(0), Some(Ask::Picture(What::Snapshot(1))));
        picture(&mut ui, What::Snapshot(1), 0);
        // A snapshot doesn't change: once is enough.
        assert_eq!(ui.ask(1_000_000), None);
        press(&mut ui, Button::Live);
        assert_eq!(ui.screen, Screen::Live { camera: 1 });
    }

    #[test]
    fn the_list_s_first_page_keeps_up() {
        let mut ui = with(1);
        press(&mut ui, Button::Events);
        ui.ask(0);
        ui.answer(Answer::Events((0..6).map(event).collect()), 0);
        for id in 0..4 {
            assert_eq!(ui.ask(0), Some(Ask::Picture(What::Thumb(id))));
            picture(&mut ui, What::Thumb(id), 0);
        }
        assert_eq!(ui.ask(LIST_EVERY), Some(Ask::Events));
        ui.answer(Answer::Events((9..12).map(event).collect()), LIST_EVERY);
        assert_eq!(ui.events[0].id, 9);
        assert_eq!(ui.ask(LIST_EVERY), Some(Ask::Picture(What::Thumb(9))));
    }

    #[test]
    fn a_later_page_stays_put() {
        let mut ui = with(1);
        press(&mut ui, Button::Events);
        ui.ask(0);
        ui.answer(Answer::Events((0..6).map(event).collect()), 0);
        press(&mut ui, Button::Next);
        ui.answer(Answer::Events((9..15).map(event).collect()), 0);
        assert_eq!((ui.screen.clone(), ui.events[0].id), (Screen::List { page: 1 }, 0));
        // Unless there is no such page any more.
        ui.answer(Answer::Events(vec![event(20)]), 0);
        assert_eq!((ui.screen.clone(), ui.events[0].id), (Screen::List { page: 0 }, 20));
    }

    #[test]
    fn a_failure_is_shown_and_tried_again() {
        let mut ui = with(1);
        ui.touch(10, 10);
        ui.redraw();
        assert_eq!(ui.ask(0), Some(Ask::Picture(What::Live(0))));
        ui.answer(Answer::Problem(Problem::Unreachable), 10);
        // The last picture stays, under the news.
        assert_eq!((ui.problem.clone(), ui.redraw()), (Some(Problem::Unreachable), Redraw::Top));
        assert_eq!(ui.ask(11), None);
        assert_eq!(ui.ask(10 + RETRY), Some(Ask::Picture(What::Live(0))));
        assert!(picture(&mut ui, What::Live(0), 6000).is_some());
        assert_eq!((ui.problem.clone(), ui.redraw()), (None, Redraw::Top));
    }

    #[test]
    fn a_login_isn_t_asked_after_so_often() {
        let mut ui = Ui::new();
        ui.ask(0);
        ui.answer(Answer::Problem(Problem::Login), 0);
        assert_eq!(ui.ask(LOGIN_RETRY - 1), None);
        assert_eq!(ui.ask(LOGIN_RETRY), Some(Ask::Cameras));
    }

    #[test]
    fn a_lost_link_starts_again() {
        let mut ui = with(1);
        press(&mut ui, Button::Events);
        ui.answer(Answer::Problem(Problem::Link), 0);
        assert_eq!(ui.buttons(), [Button::Home]);
        assert_eq!(ui.ask(RETRY), Some(Ask::Cameras));
    }

    #[test]
    fn an_answer_that_never_comes_is_a_lost_link() {
        let mut ui = with(1);
        ui.touch(10, 10);
        assert!(ui.ask(0).is_some());
        assert!(!ui.overdue(PATIENCE - 1));
        // Part of it, slowly, is something.
        let half = Answer::Picture { what: What::Live(0), width: 2, height: 1, note: String::new() };
        ui.answer(half, PATIENCE - 1);
        assert!(!ui.overdue(PATIENCE));
        assert!(ui.overdue(2 * PATIENCE));
        assert_eq!((ui.problem.clone(), ui.cameras.clone()), (Some(Problem::Link), None));
        assert!(!ui.overdue(2 * PATIENCE));
        assert_eq!(ui.ask(2 * PATIENCE + RETRY), Some(Ask::Cameras));
        // Nothing asked, nothing late.
        assert!(!with(1).overdue(u64::MAX));
    }

    #[test]
    fn an_alert_closes_unless_touched() {
        let alert = || Answer::Cameras { names: vec!["A".into(), "B".into()], alert: Some(event(3)) };
        let mut ui = Ui::new();
        ui.ask(0);
        ui.answer(alert(), 0);
        assert_eq!(ui.screen, Screen::Shot { event: 0 });
        assert_eq!(ui.ask(0), Some(Ask::Picture(What::Snapshot(3))));
        assert!(!ui.leaves(ALERT_FOR - 1) && ui.leaves(ALERT_FOR));
        ui.touch(160, 100);
        assert!(!ui.leaves(ALERT_FOR));
        press(&mut ui, Button::Back);
        assert_eq!(ui.ask(0), None, "still waiting for the snapshot");
        picture(&mut ui, What::Snapshot(3), 0);
        assert_eq!(ui.ask(0), Some(Ask::Events));
    }

    #[test]
    fn a_picture_that_isn_t_one_is_a_failure() {
        let mut ui = with(1);
        ui.ask(0);
        ui.answer(Answer::Picture { what: What::Tile(0), width: 4000, height: 1, note: String::new() }, 0);
        assert_eq!(ui.problem, Some(Problem::Failed(0)));
        let mut ui = with(1);
        ui.ask(0);
        ui.answer(Answer::Picture { what: What::Tile(0), width: 1, height: 1, note: String::new() }, 0);
        ui.answer(Answer::Rows(vec![0; 3]), 0);
        assert_eq!(ui.problem, Some(Problem::Failed(0)));
    }
}
