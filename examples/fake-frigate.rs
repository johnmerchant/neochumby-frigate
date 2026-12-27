//! A made-up Frigate on 127.0.0.1, to try the app without one:
//!
//!   cargo run --example fake-frigate -- [PORT] [--detect SECONDS]
//!
//! Its cameras, events and pictures are drawn by tests/fake. With
//! `--detect`, someone comes to the front door every so many seconds, for
//! `notify=person`.

#[cfg(not(target_arch = "arm"))]
#[path = "../tests/fake/mod.rs"]
#[allow(dead_code)]
mod fake;

#[cfg(not(target_arch = "arm"))]
fn main() {
    let mut port = 5000;
    let mut detect = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let value = if a == "--detect" { args.next().and_then(|v| v.parse().ok()) } else { a.parse().ok() };
        match (a.as_str(), value) {
            ("--detect", Some(s)) => detect = Some(s),
            (_, Some(p)) => port = p as u16,
            _ => {
                eprintln!("usage: fake-frigate [PORT] [--detect SECONDS]");
                std::process::exit(2);
            }
        }
    }
    let fake = fake::Fake::start(port, None);
    for (camera, label, score, minutes) in [
        ("front_door", "person", 0.91, 3.0),
        ("driveway", "car", 0.88, 14.0),
        ("back_garden", "dog", 0.79, 41.0),
        ("porch", "person", 0.84, 65.0),
        ("driveway", "person", 0.76, 130.0),
        ("driveway", "car", 0.93, 1500.0),
    ] {
        fake.state().detect(camera, label, score, minutes * 60.0);
    }
    fake.state().offline.push("side_gate");
    println!("fake-frigate: http://{}", fake.address);
    loop {
        std::thread::sleep(std::time::Duration::from_secs(detect.unwrap_or(3600)));
        if detect.is_some() {
            fake.state().detect("front_door", "person", 0.9, 0.0);
            println!("fake-frigate: someone at the front door");
        }
    }
}

#[cfg(target_arch = "arm")]
fn main() {}
