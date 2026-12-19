mod host;
mod panel;
mod platform;
mod trace_log;
use host::settings;
use platform::{Os, Platform};

/// The build, as `version+commit`: the same string every log starts with.
const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("RUSTYSHINE_COMMIT"));

fn main() -> anyhow::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    // Before the log opens: asking for the version leaves nothing behind but the answer.
    if args.first().map(String::as_str) == Some("--version") {
        println!("Rustyshine {VERSION}");
        return Ok(());
    }
    trace_log::init();
    Os::boot();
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
                "rustyshine [--bind IPv4|IPv6] [--port 47989] [--data-dir PATH]\nrustyshine displays\nrustyshine --version"
            );
            if !Os::USAGE.is_empty() {
                println!("{}", Os::USAGE);
            }
            Ok(())
        }
        _ => Os::run(move || host::run(&args)),
    }
}
