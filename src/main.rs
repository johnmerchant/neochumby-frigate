//! neochumby-frigate, the app in front (see lib.rs).

fn main() {
    #[cfg(target_arch = "arm")]
    {
        neochumby::debug::install("neochumby-frigate");
        if let Err(e) = neochumby_frigate::device::run() {
            eprintln!("neochumby-frigate: {e}");
            std::process::exit(1);
        }
    }
    #[cfg(not(target_arch = "arm"))]
    {
        eprintln!("neochumby-frigate: needs a Chumby");
        std::process::exit(2);
    }
}
