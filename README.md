# neochumby-frigate

[Frigate](https://frigate.video)'s cameras and detections on a Chumby
Classic: an app for [neochumby](https://github.com/johnmerchant/neochumby).

| | |
|---|---|
| ![Four cameras](docs/cameras.png) | ![One camera, live](docs/live.png) |
| ![The latest detections](docs/events.png) | ![A detection's snapshot](docs/event.png) |

(The pictures are test patterns, from the made-up Frigate in this repository.)

- **Cameras**, four at a time, each brought up to date every five seconds or
  so. Touch one for its live view: a new picture about once a second, and
  the time it was taken.
- **Events**, the latest 24 things Frigate detected: what, how sure it was,
  when and where, with a thumbnail. Touch one for its snapshot; `<` and `>`
  go to the one before and after, `LIVE` to its camera.
- **A notice**, if you ask for one: when Frigate detects what `notify`
  names (a person, say), the app opens over the start app and shows it, for
  30 seconds unless you touch it. It doesn't interrupt any other app, and
  opens at most once a minute.

There is no sound or video: a Chumby Classic has a 266 MHz ARM9 with no
floating point.

This is an independent project. It isn't affiliated with, or endorsed by,
Frigate or its developers.

## How it works

The Chumby never talks to Frigate, and never learns its address or your
login. The app's companion, which neochumbyd runs on your server, asks
Frigate for a picture when the Chumby is ready to draw one, scales it to the
size it is drawn at, and sends that over the Chumby's own encrypted link.

The companion only reads: every request is a GET, but for the login itself.
It uses Frigate's `/api/config`, `/api/<camera>/latest.jpg` and
`/api/events`. It was written against the API of Frigate 0.18.

On the Chumby the app is jailed with the screen and the touchscreen, and
nothing else: not the network.

## Installing it

You need a neochumbyd and a paired Chumby, as neochumby's README describes,
both from neochumby v2026.12.1 or later, and Frigate where neochumbyd's machine can reach it. In a checkout of
neochumby, add the app to your tree, pinned to a commit of this repository:

```sh
tools/tree OUT git+https://github.com/johnmerchant/neochumby-frigate#COMMIT
```

with the other apps you want, and `--server-target` if neochumbyd's machine
isn't x86-64 Linux. Then write the settings.

## Settings

They are in a file named `settings` in the app's directory on the server,
`apps/frigate` in neochumbyd's state directory
(`/var/lib/neochumbyd/apps/frigate/settings`, say). For one Chumby alone,
name it `settings.<chumby>`: that Chumby then uses it instead.

```ini
url=https://frigate.example:8971
user=chumby
password=the password of that user
```

| Key | |
|---|---|
| `url` | Frigate's address. The only one that is needed |
| `user`, `password` | A Frigate user. Make one for this, with the `viewer` role |
| `certificate` | The SHA-256 of Frigate's certificate, to accept that one and no other |
| `ca` | A PEM file, in the same directory, of a certificate authority to trust besides the public ones |
| `cameras` | Frigate's names for the cameras to show, in order: `front_door,driveway`. All of those on Frigate's dashboard, if unset |
| `labels` | The labels to list under events: `person,car`. All, if unset |
| `notify` | The labels to open the app for: `person`. None, if unset |

Changes take effect the next time the app opens, or within ten seconds for
`notify` if it was set already (five minutes if it wasn't).

**The password.** The file holds it as it is, so only its owner may read it:
the companion refuses a file with a password in it that others can read
(`chmod 600 settings`). The owner has to be the user the companion runs as:
neochumbyd's, or with `--app-uids` the app's own, which owns the directory.
The password is never logged or sent to the Chumby, and is sent to Frigate
only over https (or to neochumbyd's own machine).

**Post-quantum.** Over https the companion offers X25519MLKEM768 first, so
that what is recorded today stays secret from a later quantum computer, and
uses it if Frigate's web server (or the proxy before it) has it; else an
ordinary key exchange.

**The certificate.** On port 8971 Frigate makes itself a certificate that
nobody signed, so the app says "Certificate not trusted", and neochumbyd's
log has the certificate's SHA-256. Compare it with what Frigate's own
machine says of the file it uses:

```sh
openssl x509 -in fullchain.pem -noout -fingerprint -sha256
```

and set `certificate` to it. If Frigate makes a new one, set it again. There
is no setting to accept any certificate.

**Port 5000** needs no login, and lets whoever can reach it do anything.
Frigate's documentation says to keep it to the machine it runs on: use it
(`url=http://127.0.0.1:5000`) only if neochumbyd runs there too.

## Trying it without a Chumby, or Frigate

`dev/demo` runs the app on neochumby's emulated Chumby, with a neochumbyd on
your machine, and a made-up Frigate unless you give it settings. It needs a
checkout of neochumby beside this one, or where `NEOCHUMBY` says, and
[Nix](https://nixos.org), or the tools neochumby's CONTRIBUTING.md lists.

```sh
dev/demo start              # the first time builds everything: some minutes
dev/demo tap 80 45          # a touch at that pixel: the first camera
dev/demo shot live.png      # the screen
dev/demo stop
```

`NOTIFY=person DETECT=60 dev/demo start` has someone come to the made-up
front door every minute. `dev/demo start FILE` uses your own settings.

## Working on it

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo deny check
```

The tests need neither a Chumby nor Frigate: `tests/fake` is the part of
Frigate's API that the companion uses, with test patterns for pictures.

- `src/lib.rs`: what the two halves say to each other
- `src/ui.rs`, `src/view.rs`: what the screen does, and how it looks
- `src/device.rs`: the Chumby's half, on a Chumby; and the service that
  opens the app for `notify`
- `src/server/`: the companion

Never put a real camera's picture, name or address in an issue or a pull
request: `dev/demo` can show anything the app does.

## Licence

[MIT](LICENSE), as neochumby is. The Chumby's programs link neochumby's
`neochumby-softfloat`, which is GCC's soft floating point: GPL-3.0-or-later
with the GCC Runtime Library Exception, which lets them.
