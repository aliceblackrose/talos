//! Verifies a guild voice join, UDP negotiation, and leave in a test channel.

use std::{cell::Cell, env, error::Error, io, ops::ControlFlow, pin::pin, time::Duration};

use async_io::{Timer, block_on};
use futures_util::future::{Either, select};
use talos::{
    Application, BotToken, ChannelId, GuildId,
    gateway::{
        Gateway, Intents, ResumePolicy,
        voice::{VoiceEvent, VoiceJoin, VoiceSession},
    },
    rest::RestClient,
};

fn main() -> Result<(), Box<dyn Error>> {
    let guild: GuildId = env::var("TALOS_TEST_GUILD_ID")?.parse()?;
    let channel: ChannelId = env::var("TALOS_TEST_VOICE_CHANNEL_ID")?.parse()?;
    let rest = RestClient::new(&Application::from_env()?, BotToken::from_env()?)?;
    let intents = Intents::GUILDS.union(Intents::GUILD_VOICE_STATES);
    let mut gateway = Gateway::discover(&rest, intents)?;
    block_on(verify(&mut gateway, guild, channel))?;
    println!("Verified guild voice join, UDP negotiation, and leave.");
    Ok(())
}

async fn verify(
    gateway: &mut Gateway<'_>,
    guild: GuildId,
    channel: ChannelId,
) -> Result<(), Box<dyn Error>> {
    let (control, commands) = gateway.voice_control();
    let (connection, credentials) = async_channel::bounded(1);
    let mut join = None;
    let mut user = None;
    let mut dispatch_result = Ok(());
    let leaving = Cell::new(false);
    let left = Cell::new(false);
    let gateway_run = gateway.run_with_voice(commands, |event| {
        dispatch_result = (|| {
            if let Some(bot) = event.ready_user_id()? {
                user = Some(bot);
                join = Some(VoiceJoin::new(guild, channel, bot, Some(event.sequence)));
                control.join(guild, channel, false, false)?;
            }
            if let Some(join) = join.as_mut()
                && let Some(info) = join.observe(&event)?
            {
                connection
                    .try_send(info)
                    .map_err(|_| io::Error::other("unexpected second voice join"))?;
            }
            if leaving.get()
                && let Some(state) = event.voice_state()?
                && Some(state.user_id) == user
                && state.guild_id == Some(guild)
                && state.channel_id.is_none()
            {
                left.set(true);
            }
            Ok::<_, Box<dyn Error>>(())
        })();
        if left.get() || dispatch_result.is_err() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });

    let voice_run = async {
        let result = match select(
            pin!(negotiate(credentials)),
            Timer::after(Duration::from_secs(40)),
        )
        .await
        {
            Either::Left((result, _)) => result,
            Either::Right(_) => Err(io::Error::other("voice negotiation timed out").into()),
        };
        leaving.set(true);
        control.leave(guild)?;
        result
    };
    let voice_result = match select(pin!(voice_run), pin!(gateway_run)).await {
        Either::Left((result, gateway_run)) => {
            match select(gateway_run, Timer::after(Duration::from_secs(10))).await {
                Either::Left((gateway_result, _)) => gateway_result?,
                Either::Right(_) => return Err(io::Error::other("voice leave timed out").into()),
            }
            result
        }
        Either::Right((result, _)) => {
            result?;
            Err(io::Error::other("main Gateway closed before the voice run completed").into())
        }
    };
    dispatch_result?;
    voice_result?;
    if !left.get() {
        return Err(io::Error::other("Discord did not confirm the voice leave").into());
    }
    Ok(())
}

async fn negotiate(
    credentials: async_channel::Receiver<talos::gateway::voice::VoiceConnectionInfo>,
) -> Result<(), Box<dyn Error>> {
    let mut session = VoiceSession::new(credentials.recv().await?)?;
    let (_audio, commands) = session.audio_control();
    let mut ready = false;
    session
        .run(commands, ResumePolicy::default(), |event| {
            if matches!(event, VoiceEvent::Ready { .. }) {
                ready = true;
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .await?;
    if !ready {
        return Err(io::Error::other("Voice Gateway closed before UDP negotiation").into());
    }
    Ok(())
}
