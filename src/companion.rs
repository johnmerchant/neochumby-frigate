//! neochumby-frigate-companion, which neochumbyd runs for each Chumby that
//! opens the app (see lib.rs, and `server`).

fn main() {
    #[cfg(not(target_arch = "arm"))]
    if let Err(e) = neochumby_frigate::server::run() {
        eprintln!("neochumby-frigate-companion: {e}");
        std::process::exit(1);
    }
    #[cfg(target_arch = "arm")]
    {
        eprintln!("neochumby-frigate-companion: runs on neochumbyd's host");
        std::process::exit(2);
    }
}
