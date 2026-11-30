use super::*;
use crate::identity::{AccountBinding, CallNote, Identities, Role, User};
use crate::protocol::failure_kind;
use std::{future::Future, pin::Pin};

/// Outcomes safe for the HTTP adapter to expose without provider exception details.
pub(crate) enum SignInError {
    InvalidFields,
    Denied(String),
    Busy,
    Unavailable,
}

enum Entry {
    SignIn(String),
    CreateOwner(String),
    CreateAccount { method: String, member: String },
    ResetPassword(AccountBinding),
    ChangePassword(AccountBinding),
}

impl Entry {
    fn method(&self) -> &str {
        match self {
            Self::SignIn(id) | Self::CreateOwner(id) => id,
            Self::CreateAccount { method, .. } => method,
            Self::ResetPassword(binding) | Self::ChangePassword(binding) => &binding.method,
        }
    }

    fn resolve(
        self,
        method: crate::plugins::SignInMethod,
        fields: Json,
    ) -> Result<ProviderCall, SignInError> {
        let (form, address, member, binding) = match self {
            Self::SignIn(_) => (Some(method.form), Some(method.provider_action), None, None),
            Self::CreateOwner(_) => (
                method.setup_owner_form,
                method.setup_owner_action,
                None,
                None,
            ),
            Self::CreateAccount { member, .. } => (
                method.create_account_form,
                method.create_account_action,
                Some(member),
                None,
            ),
            Self::ResetPassword(binding) => {
                (None, method.reset_password_action, None, Some(binding))
            }
            Self::ChangePassword(binding) => {
                (None, method.change_password_action, None, Some(binding))
            }
        };
        if let Some(form) = form
            && !filled(form.keys(), &fields)
        {
            return Err(SignInError::InvalidFields);
        }
        let arguments = match member {
            Some(member) => serde_json::json!({"memberId": member, "fields": fields}),
            None => fields,
        };
        Ok(ProviderCall {
            method: method.id,
            address: address.ok_or(SignInError::Unavailable)?,
            arguments,
            plugin: binding.map(|binding| binding.plugin),
        })
    }
}

/// Whether `fields` holds exactly the form's fields, each as text. Anyone can
/// send these before signing in, so a wrong field name must be an answer and
/// never a panic: this runs on the server's one service task.
fn filled<'a>(form: impl ExactSizeIterator<Item = &'a String>, fields: &Json) -> bool {
    let Some(fields) = fields.as_object() else {
        return false;
    };
    form.len() == fields.len()
        && form
            .into_iter()
            .all(|key| fields.get(key).is_some_and(Json::is_string))
}

struct ProviderCall {
    method: String,
    address: String,
    arguments: Json,
    plugin: Option<String>,
}

type SignInFuture = Pin<Box<dyn Future<Output = Result<Json, String>> + Send>>;

struct Prepared {
    plugin: String,
    method: String,
    pending: SignInFuture,
    cleanup: Option<MemberAccountCleanup>,
}

pub(crate) struct AuthenticatedAccount {
    pub binding: AccountBinding,
    pub display_name: Option<String>,
    pub password_change_required: bool,
    cleanup: Option<MemberAccountCleanup>,
}

pub(crate) struct MemberAccountCleanup {
    pub(super) generation: Arc<crate::plugins::Loaded>,
    pub(super) targets: Vec<String>,
}

pub(crate) struct SignInRequest {
    entry: Entry,
    fields: Json,
    reply: oneshot::Sender<Result<Prepared, SignInError>>,
}

impl Server {
    pub(crate) async fn run_sign_in(
        &self,
        method: String,
        fields: Json,
    ) -> Result<AuthenticatedAccount, SignInError> {
        self.call_sign_in(Entry::SignIn(method), fields).await
    }

    /// Call only after the HTTP adapter checks a lease granted by a bootstrap key exchange.
    pub(crate) async fn create_owner_account(
        &self,
        method: String,
        fields: Json,
    ) -> Result<AuthenticatedAccount, SignInError> {
        self.call_sign_in(Entry::CreateOwner(method), fields).await
    }

    pub(crate) async fn create_member_account(
        &self,
        identities: &Identities,
        method: String,
        fields: Json,
    ) -> Result<User, SignInError> {
        // Reserve a completion command before the provider can commit its write.
        let permit = self
            .commands
            .reserve()
            .await
            .map_err(|_| SignInError::Unavailable)?;
        let id = uuid::Uuid::new_v4().to_string();
        let account = self
            .call_sign_in(
                Entry::CreateAccount {
                    method,
                    member: id.clone(),
                },
                fields,
            )
            .await?;
        let cleanup = account.cleanup.ok_or(SignInError::Unavailable)?;
        let user = User {
            id,
            name: account.display_name.unwrap_or_default(),
            role: Role::Member,
        };
        let saved = !user.name.is_empty()
            && identities
                .add_member_account(user.clone(), account.binding)
                .is_ok();
        let (reply, wait) = oneshot::channel();
        if saved {
            permit.send(Command::MemberAdded(user.clone(), reply));
        } else {
            permit.send(Command::MemberAccountAbandoned {
                user: user.clone(),
                cleanup,
                reply,
            });
        }
        wait.await.map_err(|_| SignInError::Unavailable)?;
        saved.then_some(user).ok_or(SignInError::Unavailable)
    }

    pub(crate) async fn reset_member_password(
        &self,
        binding: AccountBinding,
        password: String,
    ) -> Result<(), SignInError> {
        let arguments = serde_json::json!({"accountId": binding.account, "password": password});
        self.rotate_password(Entry::ResetPassword(binding.clone()), &binding, arguments)
            .await
    }

    pub(crate) async fn change_temporary_password(
        &self,
        binding: AccountBinding,
        fields: Json,
        password: String,
    ) -> Result<(), SignInError> {
        let arguments = serde_json::json!({
            "accountId": binding.account, "fields": fields, "newPassword": password
        });
        self.rotate_password(Entry::ChangePassword(binding.clone()), &binding, arguments)
            .await
    }

    async fn rotate_password(
        &self,
        entry: Entry,
        expected: &AccountBinding,
        arguments: Json,
    ) -> Result<(), SignInError> {
        let result = self.call_sign_in(entry, arguments).await?;
        if &result.binding != expected || result.password_change_required {
            return Err(SignInError::Unavailable);
        }
        Ok(())
    }

    async fn call_sign_in(
        &self,
        entry: Entry,
        fields: Json,
    ) -> Result<AuthenticatedAccount, SignInError> {
        let (reply, wait) = oneshot::channel();
        admit(
            &self.commands,
            Command::RunSignIn(SignInRequest {
                entry,
                fields,
                reply,
            }),
        )
        .map_err(|error| match error {
            Error::Overloaded => SignInError::Busy,
            _ => SignInError::Unavailable,
        })?;
        let Prepared {
            plugin,
            method,
            pending,
            cleanup,
        } = wait.await.map_err(|_| SignInError::Unavailable)??;
        let result = pending.await.map_err(|_| SignInError::Unavailable)?;
        if let Some(kind) = failure_kind(&result) {
            // Failure data and unrestricted kinds can contain submitted fields.
            let safe_kind = !kind.is_empty()
                && kind.len() <= 64
                && kind.bytes().all(|b| b.is_ascii_alphanumeric());
            return Err(SignInError::Denied(
                if safe_kind {
                    kind
                } else {
                    "SignInFailed"
                }
                .to_owned(),
            ));
        }
        let account = result["accountId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 512)
            .ok_or(SignInError::Unavailable)?
            .to_owned();
        let display_name = result["displayName"]
            .as_str()
            .and_then(|value| crate::identity::name(value).ok());
        Ok(AuthenticatedAccount {
            binding: AccountBinding {
                plugin,
                method,
                account,
            },
            display_name,
            password_change_required: result["passwordChangeRequired"] == true,
            cleanup,
        })
    }
}

impl Coordinator {
    pub(super) fn start_sign_in(&mut self, request: SignInRequest) {
        if !request.reply.is_closed() {
            let _ = request
                .reply
                .send(self.prepare_sign_in(request.entry, request.fields));
        }
    }

    fn prepare_sign_in(&mut self, entry: Entry, fields: Json) -> Result<Prepared, SignInError> {
        let loaded = self.plugins.clone().ok_or(SignInError::Unavailable)?;
        let methods = loaded
            .sign_in_methods()
            .map_err(|_| SignInError::Unavailable)?;
        let method = methods
            .into_iter()
            .find(|method| method.id == entry.method())
            .ok_or(SignInError::Unavailable)?;
        let provisioning = matches!(&entry, Entry::CreateAccount { .. });
        let call = entry.resolve(method, fields)?;
        let target = loaded
            .targets
            .get(&call.address)
            .filter(|target| {
                call.plugin
                    .as_ref()
                    .is_none_or(|plugin| *plugin == target.owner)
            })
            .ok_or(SignInError::Unavailable)?
            .clone();
        let cleanup = if provisioning {
            // Keep the cleanup from the same provider build even if a reload races the write.
            let targets =
                loaded.member_hooks(crate::plugins::MemberEvent::Removed, Some(&target.owner));
            if targets.is_empty() {
                return Err(SignInError::Unavailable);
            }
            Some(MemberAccountCleanup {
                generation: loaded.clone(),
                targets,
            })
        } else {
            None
        };
        let note = CallNote::default().with_root_args(&target.args, &call.arguments);
        let pending = self.sign_in_action(loaded, &target, call.arguments, note)?;
        Ok(Prepared {
            plugin: target.owner,
            method: call.method,
            pending,
            cleanup,
        })
    }
    fn sign_in_action(
        &mut self,
        loaded: Arc<crate::plugins::Loaded>,
        target: &crate::plugins::Target,
        arguments: Json,
        note: CallNote,
    ) -> Result<SignInFuture, SignInError> {
        let name = target.local_name.clone();
        let process = self.action_process().map(Arc::clone);
        let process = match process {
            Ok(process) => process,
            Err(error) => return Ok(Box::pin(async move { Err(error.into()) })),
        };
        let source = loaded
            .action_sources
            .get(&target.owner)
            .ok_or(SignInError::Unavailable)?
            .clone();
        let ops = crate::actions::operations(
            self.commands.clone(),
            Some(loaded),
            Some(target.owner.clone()),
            Arc::new(crate::environment::Snapshot::new(None, None)),
            process.clone(),
            crate::actions::ActionContext {
                note,
                runner: self.runner.clone(),
                lifetime: None,
                qualified: None,
                dispatch: None,
            },
        )
        .map_err(|_| SignInError::Unavailable)?;
        let timeout = sign_in_limits(self.pool.limits().clone()).call_timeout;
        let options = process.try_sign_in(timeout).ok_or(SignInError::Busy)?;
        Ok(Box::pin(async move {
            process
                .invoke_with(source, name, arguments, ops.ops, options)
                .await
        }))
    }
}

fn sign_in_limits(mut limits: engine::Limits) -> engine::Limits {
    // Password hashing in unoptimized builds can exceed the normal call
    // budget under load. Give only the debug sign-in lane more time.
    if cfg!(debug_assertions) {
        limits.call_timeout = limits.call_timeout.max(std::time::Duration::from_secs(5));
    }
    limits
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_wrong_field_name_is_rejected_without_a_panic() {
        let form = ["usernameOrEmail".to_owned(), "password".to_owned()];
        assert!(filled(
            form.iter(),
            &json!({"usernameOrEmail": "a", "password": "b"})
        ));
        for wrong in [
            json!({"identifier": "a", "password": "b"}),
            json!({"usernameOrEmail": 1, "password": "b"}),
            json!({"usernameOrEmail": "a"}),
            json!("a"),
        ] {
            assert!(!filled(form.iter(), &wrong), "{wrong}");
        }
    }
}
