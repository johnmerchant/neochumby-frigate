//! The settings, in the companion's own directory on the server
//! (neochumbyd's `<state>/apps/frigate`): `settings.<chumby>` for one
//! Chumby, else `settings` for all, a `key=value` a line.
//!
//! ```text
//! url=https://frigate.example:8971
//! user=chumby
//! password=...
//! ca=frigate-ca.pem
//! certificate=<the SHA-256 of Frigate's own certificate>
//! cameras=front_door,driveway
//! labels=person,car
//! notify=person
//! ```

use std::io;
use std::path::{Path, PathBuf};

use ureq::http::Uri;

/// Settings are at most this long: anything longer isn't settings.
const MOST: u64 = 64 * 1024;

/// Not Debug, so that the password can't end up in a log by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct Settings {
    /// Without a slash at its end.
    pub url: String,
    pub login: Option<Login>,
    /// A PEM file of certificate authorities to trust besides the public
    /// ones.
    pub ca: Option<PathBuf>,
    /// The SHA-256 of the one certificate to accept, whoever signed it.
    pub certificate: Option<[u8; 32]>,
    /// Frigate's names for the cameras to show, in order; empty for all.
    pub cameras: Vec<String>,
    /// The labels to list; empty for all.
    pub labels: Vec<String>,
    /// The labels that open the app; empty for none.
    pub notify: Vec<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Login {
    pub user: String,
    pub password: String,
}

fn list(v: &str) -> Vec<String> {
    v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

/// 64 hexadecimal digits, with or without colons between pairs, as openssl
/// prints a fingerprint.
fn sha256(v: &str) -> Option<[u8; 32]> {
    let digits: Vec<u32> = v.chars().filter(|c| *c != ':').map(|c| c.to_digit(16)).collect::<Option<_>>()?;
    let bytes: Vec<u8> = digits.chunks(2).map(|p| (p[0] * 16 + p.get(1).unwrap_or(&0)) as u8).collect();
    (digits.len() == 64).then(|| bytes.try_into().ok()).flatten()
}

/// The settings in `s`, from a file in `dir`; or what is wrong, in words
/// for the Chumby's screen. No message repeats a value: it might be the
/// password, on the wrong line.
pub fn parse(s: &str, dir: &Path) -> Result<Settings, String> {
    let mut url = None;
    let (mut user, mut password) = (None, None);
    let (mut ca, mut certificate) = (None, None);
    let (mut cameras, mut labels, mut notify) = (Vec::new(), Vec::new(), Vec::new());
    for (n, line) in s.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let n = n + 1;
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("Line {n} of the settings\nisn't key=value."));
        };
        let (key, value) = (key.trim(), value.trim());
        if value.is_empty() {
            continue;
        }
        match key {
            "url" => url = Some(value.trim_end_matches('/').to_string()),
            "user" => user = Some(value.to_string()),
            "password" => password = Some(value.to_string()),
            "ca" => ca = Some(dir.join(value)),
            "certificate" => {
                certificate = Some(sha256(value).ok_or("certificate= isn't a SHA-256:\n64 hexadecimal digits.")?);
            }
            "cameras" => cameras = list(value),
            "labels" => labels = list(value),
            "notify" => notify = list(value),
            _ => return Err(format!("Line {n} of the settings\nhas a key this doesn't know.")),
        }
    }
    let url = url.ok_or("The settings have no url=.")?;
    let login = match (user, password) {
        (Some(user), Some(password)) => Some(Login { user, password }),
        (None, None) => None,
        _ => return Err("user= and password= go together:\nonly one is set.".into()),
    };
    check(&url, login.is_some())?;
    Ok(Settings { url, login, ca, certificate, cameras, labels, notify })
}

/// Whether `url` can be used, with a login or without.
fn check(url: &str, login: bool) -> Result<(), String> {
    let bad = "url= isn't an address such as\nhttps://frigate.example:8971";
    let uri: Uri = url.parse().map_err(|_| bad)?;
    let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) else {
        return Err(bad.into());
    };
    if uri.query().is_some() || !matches!(scheme, "http" | "https") {
        return Err(bad.into());
    }
    if authority.as_str().contains('@') {
        return Err("Put the login in user= and password=,\nnot in url=.".into());
    }
    let here = matches!(authority.host(), "127.0.0.1" | "[::1]" | "localhost");
    if login && scheme == "http" && !here {
        return Err("A login needs an https:// url:\nhttp would send it for all to read.".into());
    }
    Ok(())
}

/// Only its owner may read a file that holds a password.
#[cfg(unix)]
fn private(f: &std::fs::File) -> io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    Ok(f.metadata()?.permissions().mode() & 0o077 == 0)
}

/// `chumby`'s settings: its own file, else the shared one.
pub fn read(dir: &Path, chumby: &str) -> Result<Settings, String> {
    use std::io::Read;

    for name in [format!("settings.{chumby}"), "settings".into()] {
        let file = match std::fs::File::open(dir.join(&name)) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                eprintln!("neochumby-frigate: {}: {e}", dir.join(&name).display());
                return Err(format!("The companion can't read its\n{name} file."));
            }
        };
        let mut s = String::new();
        let unreadable = |_| format!("The companion can't read its\n{name} file.");
        let private = private(&file).map_err(unreadable)?;
        file.take(MOST).read_to_string(&mut s).map_err(unreadable)?;
        let settings = parse(&s, dir)?;
        if settings.login.is_some() && !private {
            return Err(format!("Others can read the password. Run\nchmod 600 {name}"));
        }
        return Ok(settings);
    }
    eprintln!("neochumby-frigate: no settings: write {}", dir.join("settings").display());
    Err("Write url=https://your.frigate:8971 in\napps/frigate/settings, in neochumbyd's\nstate directory on the server.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(s: &str) -> Result<Settings, String> {
        parse(s, Path::new("/state"))
    }

    fn refused(s: &str) -> String {
        parsed(s).err().unwrap_or_else(|| panic!("{s:?} was taken"))
    }

    #[test]
    fn all_of_them() {
        let pin = "AB:".repeat(31) + "AB";
        let s = parsed(&format!(
            "# Frigate\nurl = https://frigate.example:8971/\nuser=chumby\npassword=a=b c\nca=ca.pem\n\
             certificate={pin}\ncameras=front_door, driveway\nlabels=person\nnotify=person,dog\n"
        ))
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(s.url, "https://frigate.example:8971");
        assert_eq!(s.login.as_ref().unwrap().password, "a=b c");
        assert_eq!(s.ca.as_deref(), Some(Path::new("/state/ca.pem")));
        assert_eq!(s.certificate, Some([0xab; 32]));
        assert_eq!(s.cameras, ["front_door", "driveway"]);
        assert_eq!((s.labels.len(), s.notify.len()), (1, 2));
    }

    #[test]
    fn a_url_is_enough() {
        let s = parsed("url=http://192.0.2.1:5000\nlabels=\n").unwrap_or_else(|e| panic!("{e}"));
        assert!(s.login.is_none() && s.cameras.is_empty() && s.labels.is_empty() && s.notify.is_empty());
    }

    #[test]
    fn what_is_wrong_is_said_without_the_values() {
        let secret = "hunter2-hunter2";
        for bad in [
            format!("url=https://a\n{secret}"),
            format!("url=https://a\npasword={secret}"),
            format!("url=https://a\npassword={secret}"),
            format!("url=https://chumby:{secret}@a"),
            format!("url=https://a\ncertificate={secret}"),
            format!("url={secret}"),
            format!("url=http://192.0.2.1:8971\nuser=a\npassword={secret}"),
        ] {
            let why = refused(&bad);
            assert!(!why.contains("hunter2"), "{why}");
            assert!(why.lines().all(|l| l.len() <= 44), "{why}");
        }
    }

    #[test]
    fn a_login_over_http_only_to_this_machine() {
        assert!(refused("url=http://frigate.example\nuser=a\npassword=b").contains("https"));
        assert!(refused("url=http://localhost.example\nuser=a\npassword=b").contains("https"));
        assert!(parsed("url=http://127.0.0.1:8971\nuser=a\npassword=b").is_ok());
    }

    #[test]
    fn not_an_address() {
        for u in ["frigate.example", "ftp://frigate.example", "https://", "https://a/?b=c"] {
            refused(&format!("url={u}"));
        }
    }

    #[test]
    #[cfg(unix)]
    fn files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("neochumby-frigate-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, s: &str, mode: u32| {
            std::fs::write(dir.join(name), s).unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
        };
        assert!(read(&dir, "den").err().unwrap().contains("apps/frigate/settings"));
        write("settings", "url=http://192.0.2.1:5000", 0o644);
        assert_eq!(read(&dir, "den").ok().unwrap().url, "http://192.0.2.1:5000");
        let login = "url=https://192.0.2.2\nuser=a\npassword=b";
        write("settings.den", login, 0o640);
        assert!(read(&dir, "den").err().unwrap().contains("chmod 600 settings.den"));
        write("settings.den", login, 0o600);
        assert_eq!(read(&dir, "den").ok().unwrap().url, "https://192.0.2.2");
        assert_eq!(read(&dir, "hall").ok().unwrap().url, "http://192.0.2.1:5000");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
