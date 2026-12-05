//! Verifies Identify and Resume against a dedicated Discord test guild.

use std::{
    cell::Cell,
    env,
    error::Error,
    future::{Future, poll_fn},
    io,
    ops::ControlFlow,
    pin::pin,
    task::Poll,
    time::Duration,
};

use async_io::{Timer, block_on};
use futures_util::future::{Either, select};
use talos::{
    Application, BotToken, GuildId,
    gateway::{Gateway, GatewayCompression, Intents, ResumePolicy, Shard},
    rest::RestClient,
};

const PHASE_TIMEOUT: Duration = Duration::from_secs(60);

fn main() -> Result<(), Box<dyn Error>> {
    let guild: GuildId = env::var("TALOS_TEST_GUILD_ID")?.parse()?;
    let mut args = env::args_os().skip(1);
    let compression = match (args.next(), args.next()) {
        (None, None) => GatewayCompression::ZlibStream,
        (Some(mode), None) if mode == "json" => GatewayCompression::None,
        #[cfg(feature = "gateway-zstd")]
        (Some(mode), None) if mode == "zstd" => GatewayCompression::ZstdStream,
        _ => {
            return Err(io::Error::other(
                "usage: gateway_smoke [json|zstd (gateway-zstd feature)]",
            )
            .into());
        }
    };
    let application = Application::from_env()?;
    let rest = RestClient::new(&application, BotToken::from_env()?)?;
    let mut gateway =
        Gateway::discover_with_compression(&rest, Intents::GUILDS, Shard::new(0, 1)?, compression)?;
    block_on(verify(&mut gateway, guild))?;
    println!("Verified Gateway READY and RESUMED.");
    Ok(())
}

async fn verify(gateway: &mut Gateway<'_>, guild: GuildId) -> Result<(), Box<dyn Error>> {
    let ready = Cell::new(None);
    let expected_guild = guild.to_string();
    {
        let mut run = pin!(gateway.run(|event| {
            if event.name == "READY" {
                let has_guild = event.data["guilds"].as_array().is_some_and(|guilds| {
                    guilds
                        .iter()
                        .any(|entry| entry["id"].as_str() == Some(expected_guild.as_str()))
                });
                ready.set(Some(has_guild));
            }
            ControlFlow::Continue(())
        }));
        let mut deadline = pin!(Timer::after(PHASE_TIMEOUT));
        poll_fn(|cx| {
            if let Poll::Ready(result) = run.as_mut().poll(cx) {
                return Poll::Ready(
                    result
                        .map_err(io::Error::other)
                        .and_then(|_| Err(io::Error::other("Gateway closed before READY"))),
                );
            }
            if let Some(has_guild) = ready.get() {
                return Poll::Ready(if has_guild {
                    Ok(())
                } else {
                    Err(io::Error::other("test guild was absent from READY"))
                });
            }
            if deadline.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "READY timed out",
                )));
            }
            Poll::Pending
        })
        .await?;
        // Dropping this connection without a close frame preserves the session
        // so the next connection can verify that Discord accepts Resume.
    }
    if !gateway.can_resume() {
        return Err(io::Error::other("READY did not establish a resumable session").into());
    }
    let mut resumed = false;
    {
        let run = pin!(gateway.run_with_resume(ResumePolicy::default(), |event| {
            if event.name == "RESUMED" {
                resumed = true;
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        }));
        match select(run, Timer::after(PHASE_TIMEOUT)).await {
            Either::Left((result, _)) => result?,
            Either::Right(_) => {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "RESUMED timed out").into());
            }
        }
    }
    if !resumed {
        return Err(io::Error::other("Gateway closed before RESUMED").into());
    }
    Ok(())
}
