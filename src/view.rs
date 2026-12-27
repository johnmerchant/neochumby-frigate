//! The screen's layout and drawing, onto any embedded-graphics target of
//! 320 by 240.
//!
//! Every screen has a bar of buttons along the bottom, tall enough for a
//! finger on a resistive touchscreen. Above it are four cameras (each 160
//! by 90, with its name under it), four detections (a row each), or one
//! picture of 320 by 180 under a line that says what it is.

use embedded_graphics::image::{Image, ImageRaw};
use embedded_graphics::mono_font::iso_8859_1::{FONT_6X10, FONT_7X13_BOLD, FONT_10X20};
use embedded_graphics::mono_font::{MonoFont, MonoTextStyle};
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::pixelcolor::raw::LittleEndian;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use embedded_graphics::text::{Baseline, Text};

use crate::ui::{PAGE, Screen, Ui};
use crate::{Picture, What};

const W: i32 = 320;
const H: i32 = 240;
const BAR: i32 = 36;
const BAR_Y: i32 = H - BAR;
/// The line over one picture.
const TOP: i32 = 24;
/// A camera in the grid: its picture, then its name.
const TILE_W: i32 = W / 2;
const TILE_H: i32 = BAR_Y / 2;
/// A detection in the list.
const ROW: i32 = BAR_Y / PAGE as i32;

const fn rgb(r: u8, g: u8, b: u8) -> Rgb565 {
    Rgb565::new(r >> 3, g >> 2, b >> 3)
}
const BACK: Rgb565 = rgb(0, 0, 0);
const PANEL: Rgb565 = rgb(24, 28, 36);
const BUTTON: Rgb565 = rgb(40, 48, 62);
const TEXT: Rgb565 = rgb(236, 240, 244);
const DIM: Rgb565 = rgb(150, 160, 174);
const TROUBLE: Rgb565 = rgb(152, 44, 36);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Home,
    Back,
    Previous,
    Next,
    Events,
    Live,
}

impl Button {
    fn text(self) -> &'static str {
        match self {
            Button::Home => "HOME",
            Button::Back => "BACK",
            Button::Previous => "<",
            Button::Next => ">",
            Button::Events => "EVENTS",
            Button::Live => "LIVE",
        }
    }
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle {
    Rectangle::new(Point::new(x, y), Size::new(w as u32, h as u32))
}

/// Button `i` of `n`: equal shares of the bar.
fn button_rect(i: usize, n: usize) -> Rectangle {
    let (i, n) = (i as i32, n as i32);
    rect(W * i / n, BAR_Y, W * (i + 1) / n - W * i / n, BAR)
}

pub fn button_at(buttons: &[Button], x: i32, y: i32) -> Option<Button> {
    let n = buttons.len();
    buttons.iter().enumerate().find(|(i, _)| button_rect(*i, n).contains(Point::new(x, y))).map(|(_, b)| *b)
}

/// The camera's place on its page.
pub fn tile_at(x: i32, y: i32) -> Option<usize> {
    (y < BAR_Y).then(|| ((y / TILE_H) * 2 + x / TILE_W) as usize)
}

/// The detection's place on its page.
pub fn row_at(y: i32) -> Option<usize> {
    (y < BAR_Y).then_some((y / ROW) as usize)
}

/// Where a picture goes: its box, which a smaller one is centred in.
fn picture_rect(what: What, place: usize) -> Rectangle {
    let place = place as i32;
    let (w, h) = what.size();
    let (x, y) = match what {
        What::Tile(_) => (place % 2 * TILE_W, place / 2 * TILE_H),
        What::Thumb(_) => (2, place * ROW + 1),
        What::Live(_) | What::Snapshot(_) => (0, TOP),
    };
    rect(x, y, w.into(), h.into())
}

fn fill<D: DrawTarget<Color = Rgb565>>(t: &mut D, r: Rectangle, c: Rgb565) -> Result<(), D::Error> {
    r.into_styled(PrimitiveStyle::with_fill(c)).draw(t)
}

/// As much of `s` as fits `width` pixels, ending in dots if it is cut.
fn fit(s: &str, font: &MonoFont, width: i32) -> String {
    let n = (width / font.character_size.width as i32).max(0) as usize;
    if s.chars().count() <= n { s.into() } else { s.chars().take(n.saturating_sub(2)).chain("..".chars()).collect() }
}

fn text<D: DrawTarget<Color = Rgb565>>(
    t: &mut D,
    s: &str,
    (x, y): (i32, i32),
    font: &MonoFont,
    c: Rgb565,
) -> Result<(), D::Error> {
    Text::with_baseline(s, Point::new(x, y), MonoTextStyle::new(font, c), Baseline::Top).draw(t).map(|_| ())
}

fn centred<D: DrawTarget<Color = Rgb565>>(
    t: &mut D,
    s: &str,
    r: Rectangle,
    font: &MonoFont,
    c: Rgb565,
) -> Result<(), D::Error> {
    let s = fit(s, font, r.size.width as i32);
    let w = s.chars().count() as i32 * font.character_size.width as i32;
    let x = r.top_left.x + (r.size.width as i32 - w) / 2;
    let y = r.top_left.y + (r.size.height as i32 - font.character_size.height as i32) / 2;
    text(t, &s, (x, y), font, c)
}

/// Everything but the pictures, whose places are left dark.
pub fn draw<D: DrawTarget<Color = Rgb565>>(t: &mut D, ui: &Ui) -> Result<(), D::Error> {
    fill(t, rect(0, 0, W, BAR_Y), BACK)?;
    if ui.cameras.is_none() {
        message(t, ui)?;
        return bar(t, &ui.buttons());
    }
    match ui.screen {
        Screen::Grid { page } => {
            let names = ui.cameras.as_deref().unwrap_or_default();
            if names.is_empty() {
                centred(t, "No cameras", rect(0, 70, W, 24), &FONT_10X20, TEXT)?;
                centred(t, "Frigate has none this login may see,", rect(0, 104, W, 14), &FONT_6X10, DIM)?;
                centred(t, "or the settings name others.", rect(0, 120, W, 14), &FONT_6X10, DIM)?;
            }
            for (i, name) in names.iter().skip(page * PAGE).take(PAGE).enumerate() {
                let r = picture_rect(What::Tile(0), i);
                fill(t, r, PANEL)?;
                let label = rect(r.top_left.x, r.top_left.y + r.size.height as i32, TILE_W, TILE_H - 90);
                centred(t, name, label, &FONT_6X10, TEXT)?;
            }
        }
        Screen::List { page } => {
            if ui.events.is_empty() {
                centred(t, "Nothing detected yet", rect(0, 90, W, 24), &FONT_10X20, DIM)?;
            }
            for (i, e) in ui.events.iter().skip(page * PAGE).take(PAGE).enumerate() {
                let y = i as i32 * ROW;
                fill(t, picture_rect(What::Thumb(0), i), PANEL)?;
                text(t, &fit(&e.label, &FONT_10X20, W - 76), (74, y + 5), &FONT_10X20, TEXT)?;
                let line = format!("{}  {}", e.when, e.camera);
                text(t, &fit(&line, &FONT_7X13_BOLD, W - 76), (74, y + 29), &FONT_7X13_BOLD, DIM)?;
                fill(t, rect(0, y + ROW - 1, W, 1), PANEL)?;
            }
        }
        Screen::Live { .. } | Screen::Shot { .. } => {}
    }
    top(t, ui)?;
    bar(t, &ui.buttons())
}

/// The line at the top: what the one picture is, or what is wrong.
pub fn top<D: DrawTarget<Color = Rgb565>>(t: &mut D, ui: &Ui) -> Result<(), D::Error> {
    let line = rect(0, 0, W, TOP);
    if let Some(p) = &ui.problem {
        fill(t, line, TROUBLE)?;
        return centred(t, p.title(), line, &FONT_7X13_BOLD, TEXT);
    }
    let (left, right) = match ui.screen {
        Screen::Live { camera } => (ui.camera(camera).to_string(), ui.note.clone()),
        Screen::Shot { event } => match ui.events.get(event) {
            Some(e) => (format!("{}  {}", e.label, e.camera), e.when.clone()),
            None => return Ok(()),
        },
        _ => return Ok(()),
    };
    fill(t, line, PANEL)?;
    let font = &FONT_7X13_BOLD;
    let x = W - 6 - right.chars().count() as i32 * 7;
    text(t, &fit(&left, font, x - 14), (6, 6), font, TEXT)?;
    text(t, &right, (x, 6), font, DIM)
}

/// Before there are cameras: what is wrong, or that it is looking.
fn message<D: DrawTarget<Color = Rgb565>>(t: &mut D, ui: &Ui) -> Result<(), D::Error> {
    let Some(p) = &ui.problem else {
        return centred(t, "Asking Frigate...", rect(0, 90, W, 24), &FONT_10X20, DIM);
    };
    centred(t, p.title(), rect(0, 60, W, 24), &FONT_10X20, TEXT)?;
    for (i, line) in p.detail().lines().take(6).enumerate() {
        centred(t, line, rect(0, 98 + 16 * i as i32, W, 14), &FONT_7X13_BOLD, DIM)?;
    }
    Ok(())
}

fn bar<D: DrawTarget<Color = Rgb565>>(t: &mut D, buttons: &[Button]) -> Result<(), D::Error> {
    fill(t, rect(0, BAR_Y, W, BAR), BACK)?;
    for (i, b) in buttons.iter().enumerate() {
        let r = button_rect(i, buttons.len());
        fill(t, r.offset(-2), BUTTON)?;
        centred(t, b.text(), r, &FONT_10X20, TEXT)?;
    }
    Ok(())
}

/// A picture in its place, or that there is none.
pub fn picture<D: DrawTarget<Color = Rgb565>>(
    t: &mut D,
    what: What,
    place: usize,
    p: Option<&Picture>,
) -> Result<(), D::Error> {
    let r = picture_rect(what, place);
    let Some(p) = p else {
        fill(t, r, PANEL)?;
        let small = matches!(what, What::Thumb(_));
        return centred(t, if small { "none" } else { "No picture" }, r, &FONT_6X10, DIM);
    };
    let (w, h) = (i32::from(p.width), i32::from(p.height));
    let (bw, bh) = (r.size.width as i32, r.size.height as i32);
    let at = r.top_left + Point::new((bw - w) / 2, (bh - h) / 2);
    // Only round the picture: a live one, drawn over the last, doesn't
    // flicker.
    let (right, below) = (at.x + w, at.y + h);
    fill(t, rect(r.top_left.x, r.top_left.y, bw, at.y - r.top_left.y), BACK)?;
    fill(t, rect(r.top_left.x, below, bw, r.top_left.y + bh - below), BACK)?;
    fill(t, rect(r.top_left.x, at.y, at.x - r.top_left.x, h), BACK)?;
    fill(t, rect(right, at.y, r.top_left.x + bw - right, h), BACK)?;
    // As wide as its rows, and as tall as there are pixels for.
    Image::new(&ImageRaw::<Rgb565, LittleEndian>::new(&p.pixels, w as u32), at).draw(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Answer, Event, Problem};
    use std::convert::Infallible;

    /// A screen in memory, which refuses what falls outside it.
    struct Screenful(Vec<Rgb565>);

    impl Screenful {
        fn new() -> Screenful {
            Screenful(vec![rgb(255, 0, 255); (W * H) as usize])
        }
        fn at(&self, x: i32, y: i32) -> Rgb565 {
            self.0[(y * W + x) as usize]
        }
        fn untouched(&self) -> usize {
            self.0.iter().filter(|c| **c == rgb(255, 0, 255)).count()
        }
    }

    impl OriginDimensions for Screenful {
        fn size(&self) -> Size {
            Size::new(W as u32, H as u32)
        }
    }

    impl DrawTarget for Screenful {
        type Color = Rgb565;
        type Error = Infallible;
        fn draw_iter<I: IntoIterator<Item = Pixel<Rgb565>>>(&mut self, pixels: I) -> Result<(), Infallible> {
            for Pixel(p, c) in pixels {
                assert!((0..W).contains(&p.x) && (0..H).contains(&p.y), "{p:?} is off the screen");
                self.0[(p.y * W + p.x) as usize] = c;
            }
            Ok(())
        }
    }

    fn event(id: u32) -> Event {
        Event {
            id,
            label: "A label much too long for its row 99%".into(),
            camera: "A camera with a very long name, really".into(),
            place: Some(0),
            when: "Mon 12:34".into(),
        }
    }

    #[test]
    fn every_screen_is_drawn_in_full_and_inside() {
        let mut ui = Ui::new();
        let check = |ui: &Ui| {
            let mut s = Screenful::new();
            draw(&mut s, ui).unwrap();
            // One picture's place is dark until it comes: nothing of what
            // was there before stays.
            assert_eq!(s.untouched(), 0, "{:?}", ui.screen);
        };
        check(&ui);
        ui.problem = Some(Problem::Setup("One line of what to do\nand another".into()));
        check(&ui);
        let names = vec!["A camera with a very long name, really".to_string(); 6];
        ui.answer(Answer::Cameras { names, alert: None }, 0);
        ui.events = (0..6).map(event).collect();
        for screen in [
            Screen::Grid { page: 0 },
            Screen::Grid { page: 1 },
            Screen::Live { camera: 5 },
            Screen::List { page: 1 },
            Screen::Shot { event: 0 },
        ] {
            ui.screen = screen;
            for problem in [None, Some(Problem::Unreachable)] {
                ui.problem = problem;
                check(&ui);
            }
        }
        ui.events.clear();
        ui.cameras = Some(Vec::new());
        for screen in [Screen::Grid { page: 0 }, Screen::List { page: 0 }] {
            ui.screen = screen;
            check(&ui);
        }
    }

    #[test]
    fn a_picture_is_centred_in_its_box() {
        let red = Picture { width: 100, height: 90, pixels: 0xf800u16.to_le_bytes().repeat(100 * 90) };
        let mut s = Screenful::new();
        picture(&mut s, What::Tile(3), 3, Some(&red)).unwrap();
        // The fourth tile starts at (160, 102): 30 dark columns, then 100 red.
        assert_eq!(s.at(189, 102), BACK);
        assert_eq!(s.at(190, 102), Rgb565::RED);
        assert_eq!(s.at(289, 191), Rgb565::RED);
        assert_eq!(s.at(290, 191), BACK);
        assert_eq!(s.untouched(), (W * H - 160 * 90) as usize);
    }

    #[test]
    fn touches_land_on_what_is_drawn_there() {
        assert_eq!(tile_at(0, 0), Some(0));
        assert_eq!(tile_at(319, 101), Some(1));
        assert_eq!(tile_at(159, 102), Some(2));
        assert_eq!(tile_at(160, 203), Some(3));
        assert_eq!(tile_at(160, 204), None);
        assert_eq!(row_at(203), Some(3));
        assert_eq!(row_at(204), None);
        let b = [Button::Back, Button::Previous, Button::Next];
        assert_eq!(button_at(&b, 0, 239), Some(Button::Back));
        assert_eq!(button_at(&b, 160, 210), Some(Button::Previous));
        assert_eq!(button_at(&b, 319, 204), Some(Button::Next));
        assert_eq!(button_at(&b, 319, 203), None);
    }
}
