mod host;
mod panel;
mod platform;
mod trace_log;
use host::settings;
use platform::{Os, Platform};

fn main() -> anyhow::Result<()> {
    trace_log::init();
    Os::boot();
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let Some(result) = Os::command(&args) {
        return result;
    }
    match args.first().map(String::as_str) {
        Some("displays") => {
            Os::init()?;
            for display in platform::capabilities().displays {
                let name = display.id;
                println!("{name}");
            }
            Ok(())
        }
        Some("--help") => {
            println!(
                "rustyshine [--bind IPv4|IPv6] [--port 47989] [--data-dir PATH]\nrustyshine displays"
            );
            if !Os::USAGE.is_empty() {
                println!("{}", Os::USAGE);
            }
            Ok(())
        }
        _ => Os::run(move || host::run(&args)),
    }
}
