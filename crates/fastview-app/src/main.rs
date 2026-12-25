#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod daemon;
mod selftest;
mod worker;

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--self-test") {
        std::process::exit(selftest::run_self_test());
    }

    if let Some(pos) = args.iter().position(|a| a == "--worker") {
        let pipe_name = args
            .iter()
            .skip(pos + 1)
            .position(|a| a == "--pipe")
            .and_then(|offset| args.get(pos + 1 + offset + 1))
            .map(String::as_str)
            .unwrap_or("");
        if pipe_name.is_empty() {
            std::process::exit(2);
        }
        std::process::exit(worker::run_worker(pipe_name));
    }

    std::process::exit(daemon::run_daemon());
}
