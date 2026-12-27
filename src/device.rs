//! The Chumby's half, on a Chumby: the screen, the touchscreen, and the
//! link to the companion, on a thread of its own so that a slow server
//! never holds up a touch.

use std::io;
use std::time::{Duration, Instant};

use neochumby::companion;
use neochumby::fb::Fb;
use neochumby::input::{Touch, Touchscreen};
use neochumby::session::Pipe;
use neochumby_sys::chan::{self, Disconnected, Receiver, Sender};

use crate::ui::{Redraw, Ui};
use crate::{Answer, Ask, Frigate, Problem, view};

/// Touches are read, and answers drawn, this often, in milliseconds.
const TICK: u32 = 30;
/// How long the link is waited on before the screen's asks are looked at.
const TURN: Duration = Duration::from_millis(30);

/// The companion's thread: opens it at the first ask, and again at the next
/// once it has gone, which the screen is told with [`Problem::Link`]. In
/// place of an ask, None drops a link the screen has given up on. Ends when
/// the screen's end of either channel goes.
fn link(asks: Receiver<Option<Ask>>, answers: Sender<Answer>) {
    loop {
        let first = match asks.recv(-1) {
            Ok(Some(Some(a))) => a,
            Ok(_) => continue,
            Err(Disconnected) => return,
        };
        let talk = || -> io::Result<()> {
            let mut link = companion::open(neochumby::companion!())?.typed::<Frigate>();
            link.send(&first)?;
            loop {
                match asks.recv(0) {
                    Ok(Some(Some(a))) => link.send(&a)?,
                    Ok(Some(None)) => return Err(io::Error::new(io::ErrorKind::TimedOut, "no answer")),
                    Ok(None) => {}
                    Err(Disconnected) => return Ok(()),
                }
                if let Some(a) = link.recv_timeout(TURN)?
                    && answers.send(a).is_err()
                {
                    return Ok(());
                }
            }
        };
        match talk() {
            Ok(()) => return,
            Err(e) => eprintln!("neochumby-frigate: the companion: {e}"),
        }
        if answers.send(Answer::Problem(Problem::Link)).is_err() {
            return;
        }
    }
}

/// The app in front.
pub fn run() -> io::Result<()> {
    let mut fb = Fb::open()?;
    let mut touchscreen = Touchscreen::open();
    let (asks, asked) = chan::channel()?;
    let (answered, answers) = chan::channel()?;
    std::thread::spawn(move || link(asked, answered));

    let start = Instant::now();
    let mut ui = Ui::new();
    let mut down = false;
    loop {
        let now = start.elapsed().as_millis() as u64;
        for t in touchscreen.poll() {
            match t {
                Touch::Down { x, y, .. } if !down => {
                    down = true;
                    ui.touch(x, y);
                }
                Touch::Down { .. } => {}
                Touch::Up => down = false,
            }
        }
        if ui.leaves(now) {
            return Ok(());
        }
        draw(&mut fb, &mut ui);
        // What has come, drawn as it does.
        while let Ok(Some(a)) = answers.recv(0) {
            let arrived = ui.answer(a, now);
            draw(&mut fb, &mut ui);
            if let Some((what, place, p)) = arrived {
                let Ok(()) = view::picture(&mut fb, what, place, p.as_ref());
            }
        }
        let ask = if ui.overdue(now) { Some(None) } else { ui.ask(now).map(Some) };
        if let Some(a) = ask
            && asks.send(a).is_err()
        {
            return Err(io::Error::other("the companion's thread has gone"));
        }
        neochumby::sleep_ms(TICK);
    }
}

fn draw(fb: &mut Fb, ui: &mut Ui) {
    let Ok(()) = match ui.redraw() {
        Redraw::Nothing => Ok(()),
        Redraw::Top => view::top(fb, ui),
        Redraw::All => view::draw(fb, ui),
    };
}

/// How long the watcher waits to look again: the settings name nothing to
/// watch for, or the companion couldn't be opened.
const IDLE: Duration = Duration::from_secs(5 * 60);
const RETRY: Duration = Duration::from_secs(30);

/// The service: asks the companion to watch, and the session to open the
/// app when it says something was detected. The session does so over the
/// start app only, so nothing else is interrupted.
pub fn watch() -> ! {
    let mut pipe = Pipe::from_env();
    loop {
        let wait = match watching(pipe.as_mut()) {
            Ok(()) => IDLE,
            Err(e) => {
                eprintln!("neochumby-frigate-watch: the companion: {e}");
                RETRY
            }
        };
        neochumby::sleep_ms(wait.as_millis() as u32);
    }
}

/// Watches until the companion goes, or says there is nothing to watch for
/// (Ok): closing the link then leaves no companion running for nothing.
fn watching(mut pipe: Option<&mut Pipe>) -> io::Result<()> {
    let mut link = companion::open(neochumby::companion!())?.typed::<Frigate>();
    link.send(&Ask::Watch)?;
    loop {
        match link.recv()? {
            None => return Err(io::Error::new(io::ErrorKind::BrokenPipe, "it has gone")),
            Some(Answer::Watching(false)) => return Ok(()),
            Some(Answer::Notice) => {
                if let Some(p) = pipe.as_mut() {
                    p.open("frigate")?;
                }
            }
            Some(_) => {}
        }
    }
}
