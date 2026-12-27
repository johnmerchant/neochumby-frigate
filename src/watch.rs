//! neochumby-frigate-watch, the app's service: opens the app when Frigate
//! detects something the settings' `notify` names (see lib.rs).

fn main() {
    #[cfg(target_arch = "arm")]
    {
        neochumby::debug::install("neochumby-frigate-watch");
        neochumby_frigate::device::watch();
    }
    #[cfg(not(target_arch = "arm"))]
    {
        eprintln!("neochumby-frigate-watch: needs a Chumby");
        std::process::exit(2);
    }
}
