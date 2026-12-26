mod discord;
mod server;
mod terminal;

use anyhow::{Result, bail};
use xuan::config::{Config, Engine, LanguagePair};
use xuan::session::{self, App, Controller, Source};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

const USAGE: &str = "\
xuan — live Chinese ↔ English subtitles for system audio

USAGE:
    xuan                      web UI at http://127.0.0.1:7878 (Start/Stop there)
    xuan --headless           start listening right away, terminal only (Ctrl+C stops)
    xuan --file <clip.wav>    translate a WAV at real-time speed instead, then exit
    xuan --discord            microphone English → Chinese in Discord (Ctrl+C stops)\n    xuan --discord-preview    microphone translation without sending DMs\n    xuan --discord-check      validate bot + target channel without sending\n    xuan --seconds <n>        stop headless capture after n seconds";

struct Args {
    headless: bool,
    file: Option<PathBuf>,
    seconds: Option<u64>,
    discord: bool,
    discord_preview: bool,
    discord_check: bool,
}

fn parse_args() -> Result<Args> {
    let mut args = Args { headless: false, file: None, seconds: None, discord: false, discord_preview: false, discord_check: false };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--headless" => args.headless = true,
            "--discord" => args.discord = true,
            "--discord-preview" => args.discord_preview = true,
            "--discord-check" => args.discord_check = true,
            "--file" => args.file = it.next().map(PathBuf::from),
            "--seconds" => args.seconds = it.next().map(|s| s.parse()).transpose()?,
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => bail!("unknown argument {other}\n\n{USAGE}"),
        }
    }
    anyhow::ensure!([args.discord, args.discord_preview, args.discord_check].into_iter().filter(|v| *v).count() <= 1, "Choose one Discord mode");
    Ok(args)
}

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    let args = parse_args()?;
    let dm = if args.discord || args.discord_check {
        let dm = discord::Discord::connect().await?;
        println!("[xuan] Discord bot verified; translations go to {}.", dm.describe());
        if args.discord_check {
            println!("[xuan] No message sent.");
            return Ok(());
        }
        Some(dm)
    } else {
        None
    };
    let microphone_mode = args.discord || args.discord_preview;
    let mut config = if microphone_mode {
        Config::for_engine(Engine::Hybrid)?
    } else {
        Config::from_env()?
    };
    if microphone_mode {
        config.pair = LanguagePair::EnZh;
        config.stt.language = "en".into();
        config.drafts.enabled = false;
    }
    let port = config.port;
    let app = Arc::new(App::new(config)?);
    app.warm_up();
    tokio::spawn(terminal::run(app.events.subscribe()));

    let source = args.file.clone().map_or(
        if microphone_mode { Source::Microphone } else { Source::SystemAudio },
        Source::Wav,
    );
    if !args.headless && !microphone_mode && args.file.is_none() {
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
    if let Some(dm) = dm {
        println!("[xuan] Sending completed English-to-Chinese translations to {}. Ctrl+C stops.", dm.describe());
        let events = app.events.subscribe();
        let delivery = async {
            let result = dm.forward(events, cancel.clone()).await;
            if result.is_err() { cancel.cancel(); }
            result
        };
        let (capture, sent) = tokio::join!(session::run(&app, &source, cancel.clone()), delivery);
        sent?;
        capture?;
    } else {
        if args.discord_preview {
            println!("[xuan] Microphone preview: no Discord messages will be sent. Ctrl+C stops.");
        }
        session::run(&app, &source, cancel).await?;
    }
    // Let the terminal printer flush the last lines.
    tokio::time::sleep(Duration::from_millis(50)).await;
    Ok(())
}
