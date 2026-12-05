use std::collections::{HashMap, hash_map::Entry};

use crate::{Application, CommandId, commands::CommandChoice};

use super::{
    ApplicationCommand, Autocomplete, CommandMessage, CommandResponse, ComponentInteraction,
    ComponentResponse, ContextMenuInteraction, CustomId, Interaction, InteractionError,
    InteractionResponse, InteractionVerifier, ModalResponse, ModalSubmission,
};

type CommandHandler =
    Box<dyn Fn(&ApplicationCommand) -> Result<CommandResponse, InteractionError> + Send + Sync>;
type ContextHandler =
    Box<dyn Fn(&ContextMenuInteraction) -> Result<CommandResponse, InteractionError> + Send + Sync>;
type AutocompleteHandler =
    Box<dyn Fn(&Autocomplete) -> Result<Vec<CommandChoice>, InteractionError> + Send + Sync>;
type ComponentHandler =
    Box<dyn Fn(&ComponentInteraction) -> Result<ComponentResponse, InteractionError> + Send + Sync>;
type ModalHandler =
    Box<dyn Fn(&ModalSubmission) -> Result<ModalResponse, InteractionError> + Send + Sync>;

/// Verifies signed requests for one application and routes to registered handlers.
///
/// Register the IDs returned by Discord during startup. Global and guild
/// commands can share a name and still route to distinct handlers.
pub struct CommandDispatcher {
    verifier: InteractionVerifier,
    commands: HashMap<CommandId, CommandHandler>,
    context_menus: HashMap<CommandId, ContextHandler>,
    autocomplete: HashMap<CommandId, AutocompleteHandler>,
    components: HashMap<CustomId, ComponentHandler>,
    modals: HashMap<CustomId, ModalHandler>,
}

impl CommandDispatcher {
    pub fn new(application: &Application) -> Result<Self, InteractionError> {
        Ok(Self {
            verifier: InteractionVerifier::new(application)?,
            commands: HashMap::new(),
            context_menus: HashMap::new(),
            autocomplete: HashMap::new(),
            components: HashMap::new(),
            modals: HashMap::new(),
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
        self.register_command_response(id, move |command| {
            handler(command).map(CommandResponse::Message)
        })
    }

    pub fn register_command_response(
        &mut self,
        id: CommandId,
        handler: impl Fn(&ApplicationCommand) -> Result<CommandResponse, InteractionError>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), InteractionError> {
        if self.context_menus.contains_key(&id) {
            return Err(InteractionError::DuplicateHandler);
        }
        let Entry::Vacant(entry) = self.commands.entry(id) else {
            return Err(InteractionError::DuplicateHandler);
        };
        entry.insert(Box::new(handler));
        Ok(())
    }

    pub fn register_context_menu(
        &mut self,
        id: CommandId,
        handler: impl Fn(&ContextMenuInteraction) -> Result<CommandResponse, InteractionError>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), InteractionError> {
        if self.commands.contains_key(&id) {
            return Err(InteractionError::DuplicateHandler);
        }
        let Entry::Vacant(entry) = self.context_menus.entry(id) else {
            return Err(InteractionError::DuplicateHandler);
        };
        entry.insert(Box::new(handler));
        Ok(())
    }

    pub fn register_component(
        &mut self,
        id: CustomId,
        handler: impl Fn(&ComponentInteraction) -> Result<ComponentResponse, InteractionError>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), InteractionError> {
        let Entry::Vacant(entry) = self.components.entry(id) else {
            return Err(InteractionError::DuplicateHandler);
        };
        entry.insert(Box::new(handler));
        Ok(())
    }

    pub fn register_modal(
        &mut self,
        id: CustomId,
        handler: impl Fn(&ModalSubmission) -> Result<CommandMessage, InteractionError>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), InteractionError> {
        self.register_modal_response(id, move |modal| handler(modal).map(ModalResponse::Message))
    }

    pub fn register_modal_response(
        &mut self,
        id: CustomId,
        handler: impl Fn(&ModalSubmission) -> Result<ModalResponse, InteractionError>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), InteractionError> {
        let Entry::Vacant(entry) = self.modals.entry(id) else {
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
    /// For handlers with side effects, use the verifier directly and claim
    /// the verified interaction ID before invoking application logic.
    pub fn dispatch(
        &self,
        signature: &str,
        timestamp: &str,
        body: &[u8],
    ) -> Result<InteractionResponse, InteractionError> {
        self.route(self.verifier.verify(signature, timestamp, body)?)
    }

    #[cfg(feature = "interaction-webhooks")]
    pub fn dispatch_with_token(
        &self,
        signature: &str,
        timestamp: &str,
        body: &[u8],
    ) -> Result<(InteractionResponse, Option<super::InteractionToken>), InteractionError> {
        let verified = self
            .verifier
            .verify_with_token(signature, timestamp, body)?;
        Ok((self.route(verified.interaction)?, verified.token))
    }

    fn route(&self, interaction: Interaction) -> Result<InteractionResponse, InteractionError> {
        match interaction {
            Interaction::Ping => Ok(InteractionResponse::Pong),
            Interaction::Command(command) => {
                let handler = self
                    .commands
                    .get(&command.command_id)
                    .ok_or(InteractionError::HandlerNotFound)?;
                handler(&command).map(Into::into)
            }
            Interaction::Autocomplete(input) => {
                let handler = self
                    .autocomplete
                    .get(&input.command().command_id)
                    .ok_or(InteractionError::HandlerNotFound)?;
                input.respond(handler(&input)?)
            }
            Interaction::ContextMenu(input) => {
                let handler = self
                    .context_menus
                    .get(&input.command_id)
                    .ok_or(InteractionError::HandlerNotFound)?;
                handler(&input).map(Into::into)
            }
            Interaction::Component(component) => {
                let handler = self
                    .components
                    .get(&component.custom_id)
                    .ok_or(InteractionError::HandlerNotFound)?;
                handler(&component).map(Into::into)
            }
            Interaction::ModalSubmit(modal) => {
                let handler = self
                    .modals
                    .get(&modal.custom_id)
                    .ok_or(InteractionError::HandlerNotFound)?;
                handler(&modal).map(Into::into)
            }
        }
    }
}
