use std::collections::{HashMap, hash_map::Entry};

use crate::{Application, CommandId, commands::CommandChoice};

use super::{
    ApplicationCommand, Autocomplete, CommandMessage, Interaction, InteractionError,
    InteractionResponse, InteractionVerifier,
};

type Handler =
    Box<dyn Fn(&ApplicationCommand) -> Result<CommandMessage, InteractionError> + Send + Sync>;
type AutocompleteHandler =
    Box<dyn Fn(&Autocomplete) -> Result<Vec<CommandChoice>, InteractionError> + Send + Sync>;

/// Verifies signed requests for one application and dispatches by Discord command ID.
///
/// Register the IDs returned by Discord during startup. Global and guild
/// commands can share a name and still route to distinct handlers.
pub struct CommandDispatcher {
    verifier: InteractionVerifier,
    commands: HashMap<CommandId, Handler>,
    autocomplete: HashMap<CommandId, AutocompleteHandler>,
}

impl CommandDispatcher {
    pub fn new(application: &Application) -> Result<Self, InteractionError> {
        Ok(Self {
            verifier: InteractionVerifier::new(application)?,
            commands: HashMap::new(),
            autocomplete: HashMap::new(),
        })
    }

    pub fn register(
        &mut self,
        id: CommandId,
        handler: impl Fn(&ApplicationCommand) -> Result<CommandMessage, InteractionError>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), InteractionError> {
        let Entry::Vacant(entry) = self.commands.entry(id) else {
            return Err(InteractionError::DuplicateHandler);
        };
        entry.insert(Box::new(handler));
        Ok(())
    }

    pub fn register_autocomplete(
        &mut self,
        id: CommandId,
        handler: impl Fn(&Autocomplete) -> Result<Vec<CommandChoice>, InteractionError>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), InteractionError> {
        let Entry::Vacant(entry) = self.autocomplete.entry(id) else {
            return Err(InteractionError::DuplicateHandler);
        };
        entry.insert(Box::new(handler));
        Ok(())
    }

    /// Verifies the request before invoking any handler. The HTTP adapter
    /// owns Discord's response deadline and delivery deduplication.
    pub fn dispatch(
        &self,
        signature: &str,
        timestamp: &str,
        body: &[u8],
    ) -> Result<InteractionResponse, InteractionError> {
        match self.verifier.verify(signature, timestamp, body)? {
            Interaction::Ping => Ok(InteractionResponse::Pong),
            Interaction::Command(command) => {
                let handler = self
                    .commands
                    .get(&command.command_id)
                    .ok_or(InteractionError::HandlerNotFound)?;
                handler(&command).map(InteractionResponse::Message)
            }
            Interaction::Autocomplete(input) => {
                let handler = self
                    .autocomplete
                    .get(&input.command().command_id)
                    .ok_or(InteractionError::HandlerNotFound)?;
                input.respond(handler(&input)?)
            }
        }
    }
}
