//! The companion against the stand-in for Frigate (tests/fake): what a
//! Chumby asks, and what it is told.
#![cfg(not(target_arch = "arm"))]

mod fake;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use fake::Fake;
use neochumby_frigate::server::Server;
use neochumby_frigate::{Answer, Ask, Event, Incoming, Picture, Problem, What};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// A companion's directory, removed when dropped.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("neochumby-frigate-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn settings(&self, s: &str) {
        let p = self.0.join("settings");
        std::fs::write(&p, s).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn server(&self) -> Server {
        Server::new(self.0.clone(), "den".into())
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn started(settings: &str) -> (Fake, Dir, Server) {
    let fake = Fake::start(0, None);
    let dir = Dir::new();
    dir.settings(&format!("url=http://{}\n{settings}", fake.address));
    let server = dir.server();
    (fake, dir, server)
}

fn cameras(s: &mut Server) -> Result<(Vec<String>, Option<Event>), Problem> {
    match s.answer(&Ask::Cameras).remove(0) {
        Answer::Cameras { names, alert } => Ok((names, alert)),
        Answer::Problem(p) => Err(p),
        a => panic!("{a:?}"),
    }
}

fn events(s: &mut Server) -> Vec<Event> {
    match s.answer(&Ask::Events).remove(0) {
        Answer::Events(e) => e,
        a => panic!("{a:?}"),
    }
}

/// The picture, put together as the Chumby does, and its note.
fn picture(s: &mut Server, what: What) -> (Option<Picture>, String) {
    let mut answers = s.answer(&Ask::Picture(what)).into_iter();
    let Some(Answer::Picture { what: got, width, height, note }) = answers.next() else { panic!("no picture") };
    assert_eq!(got, what);
    let mut p = Incoming::new(what, width, height, note.clone()).unwrap();
    for a in answers {
        let Answer::Rows(r) = a else { panic!("{a:?}") };
        assert!(p.rows(&r));
    }
    assert!(p.complete());
    (p.finish(), note)
}

#[test]
fn cameras_and_their_pictures() {
    let (fake, _dir, mut s) = started("");
    let (names, alert) = cameras(&mut s).unwrap();
    assert_eq!(names, ["Front door", "Driveway", "Back garden", "Garage", "Side gate", "Porch"]);
    assert_eq!(alert, None);
    let size = |p: Option<Picture>| p.map(|p| (p.width, p.height));
    assert_eq!(size(picture(&mut s, What::Tile(0)).0), Some((160, 90)));
    // 4 by 3.
    assert_eq!(size(picture(&mut s, What::Live(3)).0), Some((240, 180)));
    fake.state().offline.push("garage");
    assert_eq!(picture(&mut s, What::Live(3)).1, "OFFLINE");
    // A camera there isn't: nothing is asked of Frigate.
    let before = fake.state().asked.len();
    assert_eq!(picture(&mut s, What::Live(6)).0, None);
    assert_eq!(fake.state().asked.len(), before);
}

#[test]
fn the_settings_choose_cameras_and_labels() {
    let (fake, _dir, mut s) = started("cameras=garage,front_door,attic\nlabels=person\n");
    {
        let mut f = fake.state();
        f.detect("front_door", "person", 0.91, 300.0);
        f.detect("front_door", "dog", 0.9, 200.0);
        f.detect("driveway", "person", 0.9, 100.0);
        f.detect("garage", "person", 0.72, 50.0);
    }
    assert_eq!(cameras(&mut s).unwrap().0, ["Garage", "Front door"]);
    let e = events(&mut s);
    let seen: Vec<_> = e.iter().map(|e| (e.label.as_str(), e.camera.as_str(), e.place)).collect();
    assert_eq!(seen, [("Person 72%", "Garage", Some(0)), ("Person 91%", "Front door", Some(1))]);
}

#[test]
fn detections_and_their_pictures() {
    let (fake, _dir, mut s) = started("");
    fake.state().detect("back_garden", "dog", 0.8, 60.0);
    fake.state().detect("porch", "person", 0.8, 30.0);
    fake.state().events[1]["has_snapshot"] = false.into();
    cameras(&mut s).unwrap();
    let e = events(&mut s);
    let size = |p: Option<Picture>| p.map(|p| (p.width, p.height));
    assert_eq!(size(picture(&mut s, What::Thumb(e[0].id)).0), Some((48, 48)));
    assert_eq!(size(picture(&mut s, What::Snapshot(e[1].id)).0), Some((320, 180)));
    // Without a snapshot, its thumbnail.
    assert_eq!(size(picture(&mut s, What::Snapshot(e[0].id)).0), Some((180, 180)));
    // One it wasn't told of.
    assert_eq!(picture(&mut s, What::Snapshot(999)).0, None);
}

#[test]
fn only_what_notify_names_is_news_and_only_just_now() {
    let (fake, _dir, mut s) = started("notify=person\n");
    fake.state().detect("porch", "person", 0.8, 100.0);
    fake.state().detect("driveway", "car", 0.8, 5.0);
    assert_eq!(cameras(&mut s).unwrap().1, None);
    fake.state().detect("porch", "person", 0.9, 4.0);
    let alert = cameras(&mut s).unwrap().1.unwrap();
    assert_eq!((alert.label.as_str(), alert.camera.as_str()), ("Person 90%", "Porch"));
    assert!(picture(&mut s, What::Snapshot(alert.id)).0.is_some());
}

#[test]
fn it_logs_in_and_again_when_the_session_ends() {
    let (fake, dir, mut s) = started("user=chumby\npassword=not the password\n");
    fake.state().login = Some(("chumby".into(), "a made-up password".into()));
    assert_eq!(cameras(&mut s), Err(Problem::Login));
    // Not tried again at once, which Frigate might count against everyone.
    assert_eq!(cameras(&mut s), Err(Problem::Login));
    let logins = |f: &Fake| f.state().asked.iter().filter(|a| *a == "POST /api/login").count();
    assert_eq!(logins(&fake), 1);
    // The settings put right take effect without a restart.
    dir.settings(&format!("url=http://{}\nuser=chumby\npassword=a made-up password\n", fake.address));
    assert_eq!(cameras(&mut s).unwrap().0.len(), 6);
    fake.state().session = 2;
    assert!(picture(&mut s, What::Tile(0)).0.is_some());
    assert_eq!(logins(&fake), 3);
}

#[test]
fn a_login_wanted_but_not_set() {
    let (fake, _dir, mut s) = started("");
    fake.state().login = Some(("a".into(), "b".into()));
    assert_eq!(cameras(&mut s), Err(Problem::Login));
    assert_eq!(fake.state().asked, ["GET /api/config"]);
}

#[test]
fn nothing_but_the_login_is_ever_posted() {
    let (fake, _dir, mut s) = started("user=a\npassword=b\nnotify=person\n");
    fake.state().login = Some(("a".into(), "b".into()));
    fake.state().detect("porch", "person", 0.8, 3.0);
    cameras(&mut s).unwrap();
    let id = events(&mut s)[0].id;
    for what in [What::Tile(0), What::Live(0), What::Thumb(id), What::Snapshot(id)] {
        picture(&mut s, what);
    }
    let f = fake.state();
    assert!(f.asked.iter().all(|a| a.starts_with("GET /api/") || a == "POST /api/login"), "{:?}", f.asked);
}

#[test]
fn what_goes_wrong_is_said() {
    let (fake, dir, mut s) = started("");
    fake.state().broken = Some(503);
    assert_eq!(cameras(&mut s), Err(Problem::Failed(503)));
    // A port nothing listens on any more.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    dir.settings(&format!("url=http://{closed}\n"));
    assert_eq!(cameras(&mut s), Err(Problem::Unreachable));
    std::fs::remove_file(dir.0.join("settings")).unwrap();
    assert!(matches!(cameras(&mut s), Err(Problem::Setup(_))));
}

/// A stand-in that speaks TLS as 127.0.0.1, with a certificate signed by an
/// authority made here, or by itself, as Frigate's own is. With it, the
/// authority's PEM, and the certificate. Its key exchanges are rustls's
/// with ring, none of them post-quantum.
fn secure(own: bool) -> (Fake, String, CertificateDer<'static>) {
    #[allow(deprecated)]
    secure_with(own, rustls::crypto::ring::default_provider())
}

fn secure_with(own: bool, provider: rustls::crypto::CryptoProvider) -> (Fake, String, CertificateDer<'static>) {
    let name = vec!["127.0.0.1".to_string()];
    let key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = CertifiedIssuer::self_signed(ca, KeyPair::generate().unwrap()).unwrap();
    let params = CertificateParams::new(name).unwrap();
    let cert = if own { params.self_signed(&key).unwrap() } else { params.signed_by(&key, &ca).unwrap() };
    let der = cert.der().clone();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![der.clone()], PrivateKeyDer::try_from(key.serialize_der()).unwrap())
        .unwrap();
    (Fake::start(0, Some(Arc::new(config))), ca.pem(), der)
}

fn fingerprint(der: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, der).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn an_authority_of_the_owner_s() {
    let (fake, ca, _) = secure(false);
    let dir = Dir::new();
    let url = format!("url=https://{}\n", fake.address);
    dir.settings(&url);
    let mut s = dir.server();
    assert_eq!(cameras(&mut s), Err(Problem::Certificate));
    assert!(fake.state().asked.is_empty(), "asked over a connection that isn't trusted");
    std::fs::write(dir.0.join("ca.pem"), ca).unwrap();
    dir.settings(&format!("{url}ca=ca.pem\n"));
    assert_eq!(cameras(&mut s).unwrap().0.len(), 6);
    assert!(picture(&mut s, What::Live(0)).0.is_some());
    // A name that isn't the certificate's.
    dir.settings(&format!("url=https://localhost:{}\nca=ca.pem\n", fake.address.port()));
    assert_eq!(cameras(&mut s), Err(Problem::Certificate));
}

/// A server that takes nothing but the post-quantum key exchange is
/// answered with it (one without it, in the tests around this, still is).
#[test]
fn a_post_quantum_key_exchange() {
    #[allow(deprecated)]
    let ring = rustls::crypto::ring::default_provider();
    let only = rustls::crypto::CryptoProvider { kx_groups: vec![neochumby_proto::pq::X25519MLKEM768], ..ring };
    let (fake, ca, _) = secure_with(false, only);
    let dir = Dir::new();
    std::fs::write(dir.0.join("ca.pem"), ca).unwrap();
    dir.settings(&format!("url=https://{}\nca=ca.pem\n", fake.address));
    assert_eq!(cameras(&mut dir.server()).unwrap().0.len(), 6);
}

#[test]
fn a_certificate_nobody_signed() {
    let (fake, _, der) = secure(true);
    let dir = Dir::new();
    let url = format!("url=https://{}\nuser=a\npassword=b\n", fake.address);
    fake.state().login = Some(("a".into(), "b".into()));
    dir.settings(&url);
    let mut s = dir.server();
    assert_eq!(cameras(&mut s), Err(Problem::Certificate));
    dir.settings(&format!("{url}certificate={}\n", fingerprint(&der)));
    assert_eq!(cameras(&mut s).unwrap().0.len(), 6);
    // Another's isn't taken in its place, and no password goes to it.
    let (other, _, _) = secure(true);
    other.state().login = Some(("a".into(), "b".into()));
    dir.settings(&format!("url=https://{}\nuser=a\npassword=b\ncertificate={}\n", other.address, fingerprint(&der)));
    assert_eq!(cameras(&mut s), Err(Problem::Certificate));
    assert!(other.state().asked.is_empty());
}
