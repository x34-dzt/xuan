mod server;
mod terminal;

use anyhow::{Result, bail};
use xuan::config::Config;
use xuan::session::{self, App, Controller, Source};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

const USAGE: &str = "\
xuan — live Chinese → English subtitles for whatever your Mac is playing

USAGE:
    xuan                      web UI at http://127.0.0.1:7878 (Start/Stop there)
    xuan --headless           start listening right away, terminal only (Ctrl+C stops)
    xuan --file <clip.wav>    translate a WAV at real-time speed instead, then exit
    xuan --seconds <n>        with --headless, stop after n seconds";

struct Args {
    headless: bool,
    file: Option<PathBuf>,
    seconds: Option<u64>,
}

fn parse_args() -> Result<Args> {
    let mut args = Args { headless: false, file: None, seconds: None };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--headless" => args.headless = true,
            "--file" => args.file = it.next().map(PathBuf::from),
            "--seconds" => args.seconds = it.next().map(|s| s.parse()).transpose()?,
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => bail!("unknown argument {other}\n\n{USAGE}"),
        }
    }
    Ok(args)
}

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    let args = parse_args()?;
    let config = Config::from_env()?;
    let port = config.port;
    let app = Arc::new(App::new(config)?);
    app.warm_up();
    tokio::spawn(terminal::run(app.events.subscribe()));

    let source = args.file.clone().map_or(Source::SystemAudio, Source::Wav);
    if !args.headless && args.file.is_none() {
        return server::serve(Controller::new(app, source), port).await;
    }

    let cancel = CancellationToken::new();
    tokio::spawn({
        let cancel = cancel.clone();
        async move {
            match args.seconds {
                Some(s) => tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(s)) => {}
                    _ = tokio::signal::ctrl_c() => {}
                },
                None => {
                    let _ = tokio::signal::ctrl_c().await;
                }
            }
            cancel.cancel();
        }
    });
    session::run(&app, &source, cancel).await?;
    // Let the terminal printer flush the last lines.
    tokio::time::sleep(Duration::from_millis(50)).await;
    Ok(())
}
