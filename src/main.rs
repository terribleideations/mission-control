//! `mc`: the process around [`mc::cli::run_with`]. It reads the process's arguments,
//! environment, working folder and time zone, and gives it the real stdin, stdout and stderr.

use std::io::Write;

fn main() {
    // The zone is read here, while the process has one thread (`clock::Zone`).
    let zone = mc::clock::Zone::detect();
    let cwd = std::env::current_dir().unwrap_or_default();
    // A variable that is not UTF-8 is unset, as `std::env::var` reads it.
    let vars = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)));
    let env = mc::cli::Env::new(vars, cwd, zone);
    let code = mc::cli::run_with(
        std::env::args(),
        &env,
        &mut std::io::stdin(),
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    );
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}
