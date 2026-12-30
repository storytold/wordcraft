//! GeenioAI's (the AI assistant's) host on the desktop, on the Craft AI layer.
//!
//! The FANTASTICO account is a connection in the layer's shared store, the one every Craft app and
//! the launcher read: an account connected here works in the others, and one connected there
//! works here. The key lives in the system keychain (`craft-ai-native`), never in a file of ours,
//! and stays write-only for the interface: [`AssistantHost::connect`] and
//! [`AssistantHost::change_key`] store one after FANTASTICO has checked it, and only this file
//! reads it back, to read the account's credit. Requests go through the layer
//! (`craft-ai-client`), which checks the user's agreement before anything is sent and records
//! each job; the `craft-ai-fantastico` adapter carries GeenioAI's conversation and streams the
//! replies, and reads the account and its credit.
//!
//! A key stored by an older WordCraft in `<settings dir>/assistant/fantastico.key` moves into the
//! keychain the first time the assistant needs it, and the file is then removed.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use craft_ai_client::{AiClient, ConnectionManager, ProviderFactory};
use craft_ai_core::{
    AiError, AppId, Billing, Connection, ConnectionDraft, ConnectionId, ConsentLedger, ErrorKind, ModelId, Payload, Request, Role, RoleId,
    SecretString,
};
use craft_ai_fantastico::{AccountInfo, Balance, FantasticoConfig, FantasticoProvider, UreqWire, Wire};
use craft_ai_native::secrets::{EnvStore, KeychainStore, LayeredStore, SecretStore, secret_for};
use craft_ai_native::shared::SharedStore;
use craft_ai_native::{ConsentFile, HistoryFile};
use serde_json::Value;
use wordcraft_assistant::{Delta, Provider};
use wordcraft_fantastico::{TITLE, follow};
use wordcraft_ui_egui::assistant::{Account, AssistantEvent, AssistantHost, Consent, ModelInfo, Service};

/// The app, as the layer's store and consent records name it.
const APP: &str = "wordcraft";
/// GeenioAI's tool in the layer: which connection and model it runs on.
const ROLE: &str = "geenio-chat";
/// The account service a new connection points at.
const ENDPOINT: &str = "https://fantastico.cc/api";
/// The name a new connection gets, in the launcher and every app.
const LABEL: &str = "FANTASTICO";
/// The account service's site for WordCraft: where a key comes from and the credit is topped up.
const SITE: &str = "https://artcraft.fantastico.cc";
/// How every account key starts.
const KEY_PREFIX: &str = "ck-fant-";
/// The largest key file of an older WordCraft read back (a key is under a hundred bytes).
const MAX_KEY_BYTES: u64 = 4096;
/// How long `has_key`'s answer is reused: the pane asks every frame.
const HAS_KEY_TTL: Duration = Duration::from_secs(2);

fn chat_role() -> Result<Role, AiError> {
    let internal = |e: String| AiError::new(ErrorKind::Internal, e);
    Ok(Role {
        id: RoleId::new(ROLE).map_err(|e| internal(e.to_string()))?,
        label: "GeenioAI".into(),
        capability: wordcraft_fantastico::capability().map_err(internal)?,
        inputs: vec![wordcraft_fantastico::turn().map_err(internal)?],
    })
}

/// The adapter registered under its name, naming WordCraft in the provider's usage reports.
fn with_fantastico(mut factory: ProviderFactory) -> ProviderFactory {
    factory.register(craft_ai_fantastico::PROVIDER_NAME, craft_ai_fantastico::build_titled(TITLE));
    factory
}

/// Everything the host and its conversations share.
struct Layer {
    client: AiClient,
    manager: ConnectionManager,
    shared: SharedStore,
    secrets: Arc<dyn SecretStore>,
    /// Where agreements are kept; in memory for this run when there is no settings folder.
    consent_file: Option<ConsentFile>,
    ledger: Mutex<ConsentLedger>,
    role: Role,
    /// The HTTP stack the account and its credit are read through.
    wire: Arc<dyn Wire>,
}

impl Layer {
    fn new(
        app: AppId,
        shared: SharedStore,
        secrets: Arc<dyn SecretStore>,
        factory: ProviderFactory,
        probes: ProviderFactory,
        consent_file: Option<ConsentFile>,
        wire: Arc<dyn Wire>,
    ) -> Result<Self, AiError> {
        let client = AiClient::new(app, shared.clone(), secrets.clone()).with_factory(factory);
        let manager = ConnectionManager::new(shared.clone(), secrets.clone()).with_probe_factory(probes);
        Ok(Self { client, manager, shared, secrets, consent_file, ledger: Mutex::default(), role: chat_role()?, wire })
    }

    /// The FANTASTICO connection GeenioAI uses: the one its tool is bound to, else the first one.
    fn connection(&self) -> Result<Option<Connection>, String> {
        let store = self.shared.load().map_err(|e| AiError::from(e).message)?;
        if let Ok(r) = store.resolve(self.client.app(), &self.role)
            && r.connection.provider == craft_ai_fantastico::PROVIDER_NAME
        {
            return Ok(Some(r.connection.clone()));
        }
        Ok(store.connections.into_iter().find(|c| c.enabled && c.provider == craft_ai_fantastico::PROVIDER_NAME))
    }

    /// The model the tool is bound to now, when the binding works.
    fn bound(&self) -> Option<(ConnectionId, ModelId)> {
        let store = self.shared.load().ok()?;
        let r = store.resolve(self.client.app(), &self.role).ok()?;
        Some((r.connection.id.clone(), r.model.id.clone()))
    }

    fn key(&self, connection: &Connection) -> Result<String, String> {
        match secret_for(self.secrets.as_ref(), connection).map_err(|e| e.message)? {
            Some(key) => Ok(key.expose().to_string()),
            None => Err("No account key is set".into()),
        }
    }

    /// The adapter on `connection`'s key, to read the account and its credit (nothing is minted).
    fn account_client(&self, connection: &Connection) -> Result<FantasticoProvider, String> {
        let config = craft_ai_fantastico::config_for(connection, Some(SecretString::new(self.key(connection)?))).map_err(|e| e.message)?;
        self.account_for(config)
    }

    fn account_for(&self, config: FantasticoConfig) -> Result<FantasticoProvider, String> {
        FantasticoProvider::with_wire(config.with_title(TITLE), self.wire.clone()).map_err(|e| e.message)
    }

    /// Store `key` on a new connection, or on `existing`, with the models the account offers.
    fn save_key(&self, key: &str, existing: Option<&Connection>) -> Result<ConnectionId, String> {
        let mut draft = match existing {
            Some(c) => ConnectionDraft::from_connection(c),
            None => {
                let mut d = ConnectionDraft::default();
                d.label = LABEL.into();
                d.provider = craft_ai_fantastico::PROVIDER_NAME.into();
                d.endpoint = ENDPOINT.into();
                d.billing = Billing::Metered;
                d.uses_key = true;
                d.enabled = true;
                d
            }
        };
        draft.key = key.to_string();
        let tested = draft.endpoint.clone();
        let report = self.manager.test_draft(&draft).map_err(|e| e.message)?;
        if !draft.set_models(&tested, report.models) {
            return Err("The account's address changed while it was checked".into());
        }
        let saved = self.manager.save(&draft).map_err(|e| e.to_string())?;
        if let Some(w) = saved.warning {
            log::warn!("GeenioAI: {w}");
        }
        Ok(saved.id)
    }

    /// Run the tool on `model`. A model the saved list doesn't have yet is looked for in the
    /// account's current list once.
    fn bind(&self, connection: &ConnectionId, model: &str) -> Result<(), String> {
        let id = ModelId::new(model).map_err(|_| format!("{model} is not a model name"))?;
        if self.client.bind(&self.role, connection, &id).is_ok() {
            return Ok(());
        }
        self.manager.test_saved(connection, true).map_err(|e| e.message)?;
        self.client.bind(&self.role, connection, &id).map_err(|_| format!("The account does not offer the model {model}"))
    }

    /// The tool bound to `model` on GeenioAI's connection, unless it already is.
    fn ensure_bound(&self, model: &str) -> Result<(), String> {
        let connection = self.connection()?.ok_or("No account key is set")?;
        if self.bound().is_some_and(|(c, m)| c == connection.id && m.as_str() == model) {
            return Ok(());
        }
        self.bind(&connection.id, model)
    }

    /// Whether `connection` offers `model`. One its saved list doesn't have is looked for in the
    /// account's current list once.
    fn offers(&self, connection: &Connection, model: &str) -> bool {
        connection.models.iter().any(|m| m.id.as_str() == model)
            || self.manager.test_saved(&connection.id, true).is_ok_and(|report| report.models.iter().any(|m| m.id.as_str() == model))
    }

    /// The model to run on when the user has picked none: the account's suggestion, else the model
    /// the tool is bound to, else the connection's first chat model. A suggestion that is empty or
    /// that the account doesn't offer (any more) is passed over.
    fn starting_model(&self, connection: &Connection) -> Result<String, String> {
        let suggested = self.account_client(connection).ok().and_then(|c| c.account().ok()).and_then(|a| a.model);
        suggested
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty() && self.offers(connection, m))
            .or_else(|| self.bound().map(|(_, m)| m.as_str().to_string()))
            .or_else(|| connection.models.iter().map(|m| m.id.as_str()).find(|id| ModelInfo::is_chat(id)).map(str::to_string))
            .ok_or_else(|| "The account offers no models".to_string())
    }

    /// The tool bound to something: the model it has, else the one to start on.
    fn ensure_some_binding(&self) -> Result<(), String> {
        if self.bound().is_some() {
            return Ok(());
        }
        let connection = self.connection()?.ok_or("No account key is set")?;
        self.bind(&connection.id, &self.starting_model(&connection)?)
    }

    fn load_ledger(&self) -> ConsentLedger {
        match &self.consent_file {
            Some(f) => f.load_or_empty(),
            None => self.ledger.lock().unwrap_or_else(PoisonError::into_inner).clone(),
        }
    }

    fn save_ledger(&self, ledger: &ConsentLedger) -> Result<(), String> {
        match &self.consent_file {
            Some(f) => f.save(ledger).map_err(|e| e.message),
            None => {
                *self.ledger.lock().unwrap_or_else(PoisonError::into_inner) = ledger.clone();
                Ok(())
            }
        }
    }

    /// A request of the kind every turn is (text turns, tool definitions), for the agreement:
    /// agreeing to it covers them all.
    fn sample_plan(&self) -> Result<craft_ai_client::Plan, String> {
        let request = Request::new(self.role.capability.clone())
            .with_input(wordcraft_fantastico::turn()?, Payload::text(r#"{"role":"user","content":""}"#))
            .with_param("tools", Value::Array(Vec::new()));
        self.client.plan(&self.role, request).map_err(|e| e.message)
    }

    /// One model call: the conversation in, the whole reply out, its text to `on_delta` as it
    /// arrives.
    fn call(&self, request: &Value, stream: bool, on_delta: &mut (dyn FnMut(Delta<'_>) + Send)) -> Result<Value, String> {
        self.ensure_bound(wordcraft_fantastico::model_of(request)?)?;
        let req = wordcraft_fantastico::request(self.role.capability.clone(), request, stream)?;
        let plan = self.client.plan(&self.role, req).map_err(|e| e.message)?;
        let job = self.client.start(&plan, &self.load_ledger()).map_err(|e| match e.kind {
            ErrorKind::ConsentRequired => "Nothing was sent: GeenioAI needs your agreement first.".to_string(),
            _ => e.message,
        })?;
        follow(
            || job.poll(),
            || {
                let _ = job.cancel();
            },
            on_delta,
        )
    }
}

/// A conversation's model endpoint: each call is one job on the layer.
struct LayerProvider {
    layer: Arc<Layer>,
}

impl Provider for LayerProvider {
    fn complete(&mut self, request: &Value) -> Result<Value, String> {
        self.layer.call(request, false, &mut |_| {})
    }

    fn complete_streaming(&mut self, request: &Value, on_delta: &mut (dyn FnMut(Delta<'_>) + Send)) -> Result<Value, String> {
        self.layer.call(request, true, on_delta)
    }
}

/// Gives `app` its assistant (Home › GeenioAI). A run without preferences gets none, so it never touches the key.
pub fn attach(app: &mut wordcraft_ui_egui::WordApp) {
    if crate::prefs::enabled()
        && let Some(dir) = wordcraft_control_key::settings_dir()
    {
        match LayerHost::new(&dir) {
            Ok(host) => app.assistant.set_host(Arc::new(host)),
            Err(e) => log::warn!("GeenioAI is off: the AI layer is not available ({e})"),
        }
    }
}

pub struct LayerHost {
    layer: Arc<Layer>,
    /// The key file of an older WordCraft, moved into the keychain when found.
    legacy: PathBuf,
    has_key: Mutex<Option<(Instant, bool)>>,
}

impl LayerHost {
    /// The host on the layer's shared store and the system keychain.
    pub fn new(settings_dir: &Path) -> Result<Self, String> {
        let app = AppId::new(APP).map_err(|e| e.to_string())?;
        let shared = SharedStore::at_default_location().map_err(|e| AiError::from(e).message)?;
        let secrets: Arc<dyn SecretStore> = Arc::new(LayeredStore::new(vec![Box::new(EnvStore::new()), Box::new(KeychainStore::new())]));
        let consent_file = ConsentFile::at_default_location(&app);
        let mut layer = Layer::new(
            app,
            shared,
            secrets,
            with_fantastico(ProviderFactory::standard()),
            with_fantastico(ProviderFactory::probing()),
            consent_file,
            Arc::new(UreqWire::default()),
        )
        .map_err(|e| e.message)?;
        if let Some(history) = HistoryFile::at_default_location() {
            layer.client = layer.client.with_history(history);
        }
        Ok(Self::with_layer(layer, settings_dir))
    }

    fn with_layer(layer: Layer, settings_dir: &Path) -> Self {
        Self { layer: Arc::new(layer), legacy: settings_dir.join("assistant").join("fantastico.key"), has_key: Mutex::new(None) }
    }

    fn forget_has_key(&self) {
        *self.has_key.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Check `key` with the account service before anything is stored: a mistyped key is never
    /// kept. Returns the trimmed key and its account.
    fn verify(&self, key: &str) -> Result<(String, Account), String> {
        let key = key.trim().to_string();
        if !key.starts_with(KEY_PREFIX) {
            return Err("This is not an account key: an account key starts with ck-fant-".into());
        }
        let config = FantasticoConfig::new(SecretString::new(key.clone())).with_base_url(ENDPOINT);
        let info = self.layer.account_for(config)?.account().map_err(|e| match e.kind {
            ErrorKind::Auth => "FANTASTICO does not recognise this key".to_string(),
            ErrorKind::Network => "FANTASTICO cannot be reached: check the internet connection".to_string(),
            _ => e.message,
        })?;
        Ok((key, Self::account_of(info)))
    }

    fn account_of(info: AccountInfo) -> Account {
        Account { conto_id: info.account_id, model: info.model.unwrap_or_default(), remaining_usd: info.balance.as_ref().map(Self::credit) }
    }

    /// The credit as the user should see it: what is left including the unspent reservations
    /// of live keys (`totalRemaining`, worked out by the account service), so a block set aside
    /// by a key doesn't read as spent. An older server only says what is spendable right now.
    fn credit(b: &Balance) -> f64 {
        b.total_remaining_usd.filter(|t| t.is_finite()).unwrap_or(b.remaining_usd)
    }

    /// The key in an older WordCraft's file; `None` for a file that holds none (empty, not text,
    /// far too long for a key, or not an account key).
    fn read_legacy(&self) -> Option<String> {
        let size = std::fs::metadata(&self.legacy).ok()?.len();
        if size > MAX_KEY_BYTES {
            return None;
        }
        let key = std::fs::read_to_string(&self.legacy).ok()?.trim().to_string();
        key.starts_with(KEY_PREFIX).then_some(key)
    }

    /// Move an older WordCraft's key file into the keychain, when there is one and no connection
    /// yet. The file goes once the key is stored; with a connection already there it is left
    /// alone, unused.
    fn import_legacy(&self) -> Result<(), String> {
        if !self.legacy.is_file() {
            return Ok(());
        }
        // A connection is there already (made here, in the launcher or in another app): the old
        // file is an unused copy of a key in plain text, so it goes.
        if self.layer.connection()?.is_some() {
            self.drop_legacy();
            return Ok(());
        }
        let Some(key) = self.read_legacy() else { return Ok(()) };
        // The model is bound when the assistant first needs one (`provider`).
        self.layer.save_key(&key, None)?;
        self.drop_legacy();
        log::info!("GeenioAI: the account key moved into the system keychain");
        self.forget_has_key();
        Ok(())
    }

    /// Remove an older WordCraft's key file, once the key in use is stored in the keychain.
    fn drop_legacy(&self) {
        if self.legacy.is_file()
            && let Err(e) = std::fs::remove_file(&self.legacy)
        {
            log::warn!("GeenioAI: the old key file could not be removed: {e}");
        }
    }

    fn connection(&self) -> Result<Connection, String> {
        self.import_legacy()?;
        self.layer.connection()?.ok_or_else(|| "No account key is set".to_string())
    }
}

impl AssistantHost for LayerHost {
    fn service(&self) -> Service {
        Service { name: "FANTASTICO".into(), url: SITE.into(), key_prefix: KEY_PREFIX.into() }
    }

    fn has_key(&self) -> bool {
        let mut cached = self.has_key.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, answer)) = *cached
            && at.elapsed() < HAS_KEY_TTL
        {
            return answer;
        }
        // An older key file counts only when a key can be read from it: any other leaves the user to connect one.
        let answer = self.read_legacy().is_some() || self.layer.connection().ok().flatten().is_some();
        *cached = Some((Instant::now(), answer));
        answer
    }

    fn connect(&self, key: String) -> Result<Account, String> {
        self.forget_has_key();
        // Only a stored connection counts: an older key file is replaced by a checked new key.
        if self.layer.connection()?.is_some() {
            return Err("A key is already set on this computer".into());
        }
        let (key, account) = self.verify(&key)?;
        let id = self.layer.save_key(&key, None)?;
        self.drop_legacy();
        if let Err(e) = self.layer.bind(&id, &account.model) {
            log::warn!("GeenioAI: {e}");
        }
        self.forget_has_key();
        Ok(account)
    }

    fn change_key(&self, key: String) -> Result<Account, String> {
        let (key, account) = self.verify(&key)?;
        // The checked new key replaces whatever was there, an older key file included.
        let existing = self.layer.connection()?;
        let id = self.layer.save_key(&key, existing.as_ref())?;
        self.drop_legacy();
        if self.layer.bound().is_none() {
            let _ = self.layer.bind(&id, &account.model);
        }
        self.forget_has_key();
        Ok(account)
    }

    /// The account's chat models, read again from the account and kept on the connection.
    fn models(&self) -> Result<Vec<ModelInfo>, String> {
        let connection = self.connection()?;
        let report = self.layer.manager.test_saved(&connection.id, true).map_err(|e| e.message)?;
        let mut models: Vec<ModelInfo> = report
            .models
            .into_iter()
            .filter(|m| ModelInfo::is_chat(m.id.as_str()))
            .map(|m| ModelInfo {
                id: m.id.as_str().to_string(),
                name: (m.label != m.id.as_str()).then(|| m.label.clone()),
                // Millionths of a dollar per million tokens, as dollars per million tokens.
                #[allow(clippy::cast_precision_loss)]
                output_usd_per_million: m.pricing.and_then(|p| p.output_micros_per_mtok).map(|micros| micros as f64 / 1_000_000.0),
            })
            .collect();
        models.sort_by_key(|m| m.name.as_deref().unwrap_or(&m.id).to_lowercase());
        Ok(models)
    }

    fn account(&self) -> Option<Account> {
        let connection = self.connection().ok()?;
        let info = self.layer.account_client(&connection).ok()?.account().ok()?;
        Some(Self::account_of(info))
    }

    /// The conversation's endpoint, and the model it starts on ([`Layer::starting_model`]).
    fn provider(&self) -> Result<(Box<dyn Provider + Send>, String), String> {
        let connection = self.connection()?;
        let model = self.layer.starting_model(&connection)?;
        if self.layer.bound().is_none() {
            self.layer.bind(&connection.id, &model)?;
        }
        Ok((Box::new(LayerProvider { layer: self.layer.clone() }), model))
    }

    fn balance(&self) -> Option<f64> {
        let connection = self.connection().ok()?;
        self.layer.account_client(&connection).ok()?.balance().ok().map(|b| Self::credit(&b))
    }

    fn event(&self, event: &AssistantEvent) {
        match event {
            AssistantEvent::KeyRegistered { conto_id } => {
                log::info!("GeenioAI: the key of FANTASTICO account {conto_id} is now stored")
            }
            AssistantEvent::KeyChanged { conto_id } => {
                log::info!("GeenioAI: the stored key was replaced; it belongs to FANTASTICO account {conto_id}")
            }
        }
    }

    /// Asked while WordCraft has no agreement for GeenioAI's connection. A connection that can't
    /// be planned for asks nothing here: the turn then fails with the reason.
    fn consent(&self) -> Option<Consent> {
        self.connection().ok()?;
        self.layer.ensure_some_binding().ok()?;
        let plan = self.layer.sample_plan().ok()?;
        plan.needs_consent(&self.layer.load_ledger())
            .then(|| Consent { service: "FANTASTICO".into(), destination: plan.disclosure().destination.clone() })
    }

    fn agree(&self) -> Result<(), String> {
        let plan = self.layer.sample_plan()?;
        let mut ledger = self.layer.load_ledger();
        ledger.grant(plan.disclosure());
        self.layer.save_ledger(&ledger)
    }
}

#[cfg(test)]
mod tests;
