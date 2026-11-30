use super::*;
use crate::plugins::{MemberEvent, install, release::Failure};

impl Coordinator {
    pub(super) fn metadata(&self) -> Result<Json, Error> {
        let plugins = self.plugins.as_ref().ok_or_else(|| {
            Error::Invalid("Server uses a legacy bundle, not a plugin installation".into())
        })?;

        Ok(plugins.metadata())
    }

    pub(super) fn catalog_page(&self, revision: Option<&str>, offset: u64) -> Result<Json, String> {
        let loaded = self.plugins.as_ref().ok_or("No plugin installation")?;

        if revision.is_some_and(|r| r != loaded.catalog.revision) {
            return Err("Plugin generation changed".into());
        }
        // Serialize once per generation, rather than once per page (quadratic
        // in catalog size). Paging bounds wire memory, never plugin count.
        let text = &loaded.catalog_text;

        let start = usize::try_from(offset).map_err(|_| "Invalid catalog offset")?;

        if start > text.len() || !text.is_char_boundary(start) {
            return Err("Invalid catalog offset".into());
        }
        // Byte pages also bound a single unusually large manifest. Escaping can
        // expand 8 KiB at most sixfold, safely below either transport's cap.
        let mut end = (start + 8192).min(text.len());

        while !text.is_char_boundary(end) {
            end -= 1;
        }

        Ok(
            serde_json::json!({"revision":loaded.catalog.revision, "text":&text[start..end], "next":end,"done":end == text.len()}),
        )
    }

    pub(super) async fn control(&mut self, command: Command) {
        match command {
            Command::Storage(command) => Box::pin(self.storage_command(*command)).await,
            Command::UpdateUser(user, reply) => {
                for client in self.sessions.values_mut() {
                    let mut current = client.auth.caller.write().expect("auth lock");
                    if current.user.id != user.id || current.user == user {
                        continue;
                    }
                    current.user = user.clone();
                    for subscription in client.subscriptions.values_mut() {
                        subscription.dirty = true;
                    }
                }
                self.refresh().await;
                let _ = reply.send(());
            }
            Command::MemberAdded(user, reply) => {
                Box::pin(self.member_hooks(MemberEvent::Added, &user)).await;
                let _ = reply.send(());
            }
            Command::MemberRemoved { id, user, reply } => {
                let result = Box::pin(window_state::remove_users(&self.database, &[id])).await;
                if let Some(user) = user {
                    Box::pin(self.member_hooks(MemberEvent::Removed, &user)).await;
                }
                let _ = reply.send(result);
            }
            Command::MemberAccountAbandoned {
                user,
                cleanup,
                reply,
            } => {
                Box::pin(self.abandon_member_account(&user, cleanup)).await;
                let _ = reply.send(());
            }
            Command::RemoveUserWindowState(ids, reply) => {
                let result = Box::pin(window_state::remove_users(&self.database, &ids)).await;
                let _ = reply.send(result);
            }
            Command::RunFunction(call) => self.run_function(call).await,
            Command::CurrentPlugins(reply) => drop(reply.send(self.plugins.clone())),
            Command::Plugins(reply) => drop(reply.send(self.metadata())),
            Command::RunSignIn(request) => self.start_sign_in(request),
            Command::SignInMethods(reply) => {
                let result = match &self.plugins {
                    Some(loaded) => loaded.sign_in_methods(),
                    None => Ok(Vec::new()),
                };
                let _ = reply.send(result);
            }
            Command::HttpAction(id, path, reply) => self.reply_http_route(&id, &path, reply),
            Command::Asset(revision, id, name, reply) => {
                drop(reply.send(self.plugin_asset(revision.as_deref(), &id, &name)));
            }
            Command::PreparePluginEdit(guard, reply) => {
                let _ = reply.send(self.recover_plugin_folders().map(|()| guard));
            }
            Command::ChangePlugins {
                change,
                guard,
                reply,
            } => {
                let result = Box::pin(self.change_plugins(change)).await;
                drop(guard);
                let _ = reply.send(result);
            }
            Command::Reload(id, reply) => {
                let result = self.reload(&id).await;

                let _ = reply.send(result);
            }
            _ => unreachable!("application commands have their own admission path"),
        }
    }

    fn plugin_asset(
        &self,
        revision: Option<&str>,
        id: &str,
        name: &str,
    ) -> Result<Option<Arc<crate::plugins::Asset>>, Error> {
        let loaded = self
            .plugins
            .as_ref()
            .ok_or_else(|| Error::Invalid("No plugin installation".into()))?;
        if revision.is_some_and(|value| value != loaded.catalog.revision) {
            return Ok(None);
        }
        Ok(loaded
            .catalog
            .plugins
            .get(id)
            .and_then(|plugin| plugin.ui_asset(name)))
    }

    async fn member_hooks(&mut self, event: MemberEvent, user: &crate::identity::User) {
        let Some(loaded) = self.plugins.clone() else {
            return;
        };
        let targets = loaded.member_hooks(event, None);
        self.run_member_hooks(event, user, loaded, targets).await;
    }

    async fn abandon_member_account(
        &mut self,
        user: &crate::identity::User,
        cleanup: sign_in::MemberAccountCleanup,
    ) {
        self.run_member_hooks(
            MemberEvent::Removed,
            user,
            cleanup.generation,
            cleanup.targets,
        )
        .await;
    }

    async fn run_member_hooks(
        &mut self,
        event: MemberEvent,
        user: &crate::identity::User,
        generation: Arc<crate::plugins::Loaded>,
        targets: Vec<String>,
    ) {
        let args = serde_json::json!(user);
        for target in targets {
            // Hooks run as private mutations so they can update plugin data
            // without borrowing the managing person's session or device.
            let result = Box::pin(self.invoke_function_in(
                Some(generation.clone()),
                &target,
                args.clone(),
                true,
                Default::default(),
            ))
            .await;
            if !matches!(result, Ok(value) if crate::protocol::failure_kind(&value).is_none()) {
                eprintln!(
                    "Membership hook failed: {} {target} member={:?}",
                    event.name(),
                    user.id
                );
            }
        }
        self.drain_changes();
        self.refresh().await;
    }

    pub(super) async fn reload(&mut self, id: &str) -> Result<Json, Error> {
        if id == "auth" {
            return Err(Error::Invalid("auth is built into the server".into()));
        }
        self.reload_plugins(Some(id), None, None).await
    }

    fn recover_plugin_folders(&self) -> Result<(), Failure> {
        let loaded = self
            .plugins
            .as_ref()
            .ok_or_else(|| Failure::input("No plugin installation"))?;
        install::recover(&loaded.catalog.plugins_folder, self.database.directory())
            .map_err(Failure::local)
    }

    async fn change_plugins(&mut self, change: install::Change) -> Result<(), Failure> {
        let previous = self
            .plugins
            .clone()
            .ok_or_else(|| Failure::input("No plugin installation"))?;
        let root = &previous.catalog.plugins_folder;
        let plan = change
            .plan(root, &previous.catalog)
            .map_err(|error| Failure::release(error.to_string()))?;
        let mut folders =
            install::Folders::new(root, self.database.directory()).map_err(Failure::local)?;
        if let Err(error) = plan.apply(&mut folders) {
            folders.restore().map_err(Failure::local)?;
            return Err(Failure::local(error));
        }

        if let Err(error) = self
            .reload_plugins(None, Some(&change), Some(&mut folders))
            .await
        {
            if let Err(restore) = folders.restore() {
                return Err(Failure::local(format!("{error}; {restore}")));
            }
            // A late failure may have persisted candidate metadata. Reload
            // from the previous folders and the live generation's sources.
            if let Err(restore) = self.reload_plugins(None, None, None).await {
                eprintln!("Could not reload restored plugin folders: {restore}");
            }
            return Err(Failure::release(error.to_string()));
        }
        folders.finish();
        Ok(())
    }

    async fn reload_plugins(
        &mut self,
        id: Option<&str>,
        change: Option<&install::Change>,
        folders: Option<&mut install::Folders>,
    ) -> Result<Json, Error> {
        let root = self
            .plugin_root
            .as_ref()
            .ok_or_else(|| Error::Invalid("No plugin installation to reload".into()))?;

        let catalog = match &self.plugins {
            Some(previous) => {
                let sources = &previous.catalog.sources;
                let sources =
                    change.map_or_else(|| sources.clone(), |change| change.sources(sources));
                crate::plugins::Catalog::read_for_reload(root, &previous.catalog, id, sources)?
            }
            None => crate::plugins::Catalog::read(root)?,
        };
        if let Some(id) = id
            && !catalog.plugins.contains_key(id)
            && !catalog.removed_plugins.iter().any(|removed| removed == id)
        {
            let reason = catalog
                .scan_skip_reason(id)
                .map_or_else(|| format!("Plugin is not installed: {id}"), str::to_owned);
            return Err(Error::Invalid(reason));
        }

        let candidate =
            crate::plugins::Loaded::load_reusing(catalog, &self.pool, self.plugins.as_deref(), id)
                .await?;
        if let Some(change) = change {
            change.check(&candidate.catalog, &candidate.skipped)?;
        }
        if id.is_none()
            && let Some(previous) = &self.plugins
        {
            for id in previous.catalog.plugins.keys() {
                if !change.is_some_and(|change| change.skips(id))
                    && !candidate.catalog.plugins.contains_key(id)
                {
                    let reason = candidate
                        .skipped
                        .get(id)
                        .map(String::as_str)
                        .or_else(|| candidate.catalog.scan_skip_reason(id))
                        .unwrap_or("the plugin is missing from the candidate catalog");
                    return Err(Error::Invalid(format!("{id}: {reason}")));
                }
            }
        }
        self.commit_reload(candidate, folders).await
    }

    async fn commit_reload(
        &mut self,
        mut candidate: crate::plugins::Loaded,
        folders: Option<&mut install::Folders>,
    ) -> Result<Json, Error> {
        Box::pin(candidate.record_grants(&self.database, self.plugins.as_deref())).await?;
        install::persist_sources(self.database.directory(), &candidate.catalog.sources)?;
        candidate
            .catalog
            .persist_install_order(self.database.directory())?;
        let candidate = Arc::new(candidate);
        self.runner
            .update_plugins(Some(candidate.clone()))
            .map_err(|error| Error::Invalid(error.to_string()))?;
        // This command follows every previously accepted invocation's complete
        // commit/rollback. Nothing below can fail before the generation swap.
        self.retire_actions_for_reload(&candidate);
        self.kinds = candidate.client_kinds();

        let changed = self.changed_plugins(&candidate);
        self.plugins = Some(candidate.clone());
        if let Some(folders) = folders {
            folders.commit();
        }

        // Cleanup cannot roll back a committed generation. Report failures in
        // the server log and still attempt each independent cleanup.
        let removed = &candidate.catalog.removed_plugins;
        if let Err(error) = Box::pin(window_state::remove_plugins(&self.database, removed)).await {
            eprintln!("Could not remove plugin window state: {error}");
        }
        match Box::pin(self.storage_records.remove_plugins(&self.database, removed)).await {
            Ok(removed) => self.unlink_storage(Ok(removed), None),
            Err(error) => eprintln!("Could not remove plugin storage records: {error}"),
        }

        let catalog = self.metadata()?;
        // Use the same bounded ordered stream as data updates. A stale asset
        // request carries its catalog revision and cannot mix generations.
        for session in self.sessions.keys().copied().collect::<Vec<_>>() {
            self.emit(
                session,
                Event::PluginChanged {
                    plugins: changed.iter().cloned().collect(),
                    catalog: serde_json::json!({"revision": catalog["revision"], "paged": true}),
                },
            );
        }
        self.invalidate(None);
        self.refresh().await;
        self.metadata()
    }

    fn changed_plugins(
        &self,
        candidate: &crate::plugins::Loaded,
    ) -> std::collections::BTreeSet<String> {
        let Some(previous) = &self.plugins else {
            return Default::default();
        };
        previous
            .catalog
            .plugins
            .keys()
            .chain(candidate.catalog.plugins.keys())
            .filter(|id| !candidate.same_plugin(previous, id))
            .cloned()
            .collect()
    }

    fn retire_actions_for_reload(&self, candidate: &crate::plugins::Loaded) {
        let Some(previous) = &self.plugins else {
            return;
        };
        if let Some(process) = &self.action_process {
            for (id, source) in &previous.action_sources {
                if !candidate.same_action_source(previous, id) {
                    process.retire(source);
                }
            }
        }
    }

    pub(super) fn asset_page(
        &mut self,
        session: u64,
        id: u64,
        plugin: String,
        name: String,
        revision: String,
        offset: u64,
    ) {
        let result = (|| {
            let loaded = self.plugins.as_ref().ok_or("No plugin installation")?;

            if loaded.catalog.revision != revision {
                return Err("Plugin generation changed".to_owned());
            }

            let bytes = loaded
                .catalog
                .plugins
                .get(&plugin)
                .and_then(|p| p.ui_asset(&name))
                .ok_or("Unknown plugin UI asset")?;
            bytes.page(offset).map_err(|e| e.to_string())
        })();
        self.respond(session, id, result);
    }
}
