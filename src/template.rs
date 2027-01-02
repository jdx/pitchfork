//! Tera template rendering for pitchfork.toml configuration fields.
//!
//! Allows `run`, `env` values, `hooks.*`, the readiness fields (`ready_cmd`,
//! `ready_http`, `ready_port`, `ready_output`), and the health check fields
//! (`health_cmd`, `health_http`, `health_port`) to use Tera templates like
//! `{{ daemons.redis.ports[0] }}` to reference computed values from other daemons.
//!
//! Templates are resolved level-by-level along the dependency order: each level
//! can reference daemons from previous levels (which have already started and
//! had their ports resolved).

use crate::daemon_id::DaemonId;
use crate::pitchfork_toml::{PitchforkTomlDaemon, TemplateInstance};
use crate::settings::settings;
use indexmap::IndexMap;
use std::collections::HashMap;
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// DaemonTemplateState
// ---------------------------------------------------------------------------

/// Resolved state of a daemon available for template rendering.
#[derive(Debug, Clone)]
pub struct DaemonTemplateState {
    pub ports: Vec<u16>,
    pub id: String,
    pub name: String,
    pub namespace: String,
    pub slug: Option<String>,
    /// Hostname the proxy routes to this daemon, without the TLD, followed by
    /// its `proxy_path` when it has one. Templates see [`Self::hostname`].
    pub host: Option<String>,
    pub dir: PathBuf,
    /// The `url` the daemon declares, still a template.
    pub declared_url: Option<String>,
    /// The daemon template instance the daemon is a copy for, if any.
    pub instance: Option<TemplateInstance>,
}

impl DaemonTemplateState {
    /// The hostname alone, without a `proxy_path`.
    fn hostname(&self) -> Option<&str> {
        let host = self.host.as_deref()?;
        Some(crate::proxy::hostname::split_route(host).0)
    }

    fn port(&self) -> Option<u16> {
        self.ports.first().copied()
    }

    /// The URL to hand out for this daemon: the proxy's when it serves the
    /// daemon, otherwise the one the daemon declares, rendered with its own
    /// port. `None` when neither exists or the declared one doesn't render.
    fn url(&self) -> Option<String> {
        self.url_with(&settings())
    }

    fn url_with(&self, settings: &crate::settings::Settings) -> Option<String> {
        crate::proxy::build_proxy_url(self.host.as_deref(), settings)
            .or_else(|| self.render_declared_url())
    }

    fn render_declared_url(&self) -> Option<String> {
        let url = self.try_render_declared_url();
        if url.is_none() && self.declared_url.is_some() {
            // Neither the template nor the error goes in the log: a declared
            // url can carry credentials, and a render error may quote it.
            log::warn!("daemon {}: cannot render its declared url", self.id);
        }
        url
    }

    /// [`Self::render_declared_url`] without the warning, for callers that
    /// render over and over.
    fn try_render_declared_url(&self) -> Option<String> {
        let template = self.declared_url.as_deref()?;
        let mut tera = new_tera();
        let mut ctx = tera::Context::new();
        ctx.insert("port", &self.port());
        ctx.insert("ports", &self.ports);
        ctx.insert("name", &self.name);
        ctx.insert("namespace", &self.namespace);
        ctx.insert("id", &self.id);
        ctx.insert("slug", &self.slug);
        ctx.insert("host", &self.hostname());
        ctx.insert("dir", &self.dir.to_string_lossy());
        ctx.insert("instance", &self.instance.as_ref().map(|i| &i.name));
        ctx.insert("instance_index", &self.instance.as_ref().map(|i| i.index));
        tera.add_raw_template("url", template)
            .and_then(|()| tera.render("url", &ctx))
            .ok()
    }
}

/// The `url` a daemon declares, rendered with `ports`, as an address a browser
/// can open. `None` when it declares none, it doesn't render, or it isn't
/// HTTP(S), such as `redis://` or `javascript:`.
///
/// A username and password are left out, so that the web UI doesn't show them.
pub(crate) fn declared_http_url(
    id: &DaemonId,
    config: &PitchforkTomlDaemon,
    ports: &[u16],
    global_slugs: &IndexMap<String, crate::pitchfork_toml::SlugEntry>,
) -> Option<String> {
    let declared_url = config.url.clone()?;
    let state = DaemonTemplateState {
        ports: ports.to_vec(),
        id: id.qualified(),
        name: id.name().to_string(),
        namespace: id.namespace().to_string(),
        slug: crate::pitchfork_toml::PitchforkToml::find_slug_for_daemon_in_registry(
            id,
            global_slugs,
        ),
        // Only used when the proxy doesn't serve the daemon, so it has none.
        host: None,
        dir: crate::ipc::batch::resolve_daemon_dir(
            config.dir.as_deref(),
            config.path.as_deref(),
            config.effective_user().as_deref(),
        ),
        declared_url: Some(declared_url),
        instance: config.instance.clone(),
    };
    let mut url = reqwest::Url::parse(&state.try_render_declared_url()?).ok()?;
    // Port 0 asks the system for a port, so it is not an address. It is still
    // there until pitchfork has seen which port the daemon listens on.
    if !matches!(url.scheme(), "http" | "https") || url.port() == Some(0) {
        return None;
    }
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    Some(url.into())
}

// ---------------------------------------------------------------------------
// TemplateContext
// ---------------------------------------------------------------------------

/// Context for rendering Tera templates in pitchfork.toml fields.
pub struct TemplateContext {
    self_state: DaemonTemplateState,
    daemon_states: HashMap<String, DaemonTemplateState>,
    /// Rendered environment variables for the current daemon, exposed as `env`
    /// in templates (e.g. `{{ env.GRAM_HOST }}`). Set via [`set_env`] after env
    /// values have been rendered, so it is `None` during env-value rendering
    /// itself (preventing self-reference cycles).
    env: Option<IndexMap<String, String>>,
    /// The daemon template instance the daemon is a copy for, if any.
    instance: Option<TemplateInstance>,
}

impl TemplateContext {
    /// Build a template context for a daemon.
    ///
    /// - `id`: the daemon being rendered
    /// - `daemon_config`: its pitchfork.toml config
    /// - `resolved_daemons`: map of daemon ID -> resolved ports from previous levels
    /// - `daemon_configs`: the full PitchforkToml.daemons map for looking up dir/slug
    pub fn new(
        id: &DaemonId,
        daemon_config: &PitchforkTomlDaemon,
        resolved_daemons: &HashMap<DaemonId, Vec<u16>>,
        daemon_configs: &IndexMap<DaemonId, PitchforkTomlDaemon>,
    ) -> Self {
        let global_slugs = crate::pitchfork_toml::PitchforkToml::read_global_slugs();
        // Deriving a hostname reads configuration and walks the project's
        // checkouts. With the proxy off there is no URL to render either way,
        // so `{{ host }}` and `{{ url }}` are null and the work is skipped.
        let proxy_enabled = settings().proxy.enable;
        let host_of = |id: &DaemonId, config: &PitchforkTomlDaemon| {
            proxy_enabled
                .then(|| crate::proxy::hostname::host_for_daemon(id, Some(config), &global_slugs))
                .flatten()
        };
        let effective_user = daemon_config.effective_user();
        let dir = crate::ipc::batch::resolve_daemon_dir(
            daemon_config.dir.as_deref(),
            daemon_config.path.as_deref(),
            effective_user.as_deref(),
        );

        // The port the daemon is configured for. The supervisor settles the final
        // one after rendering, so it can differ when the port is bumped; `$PORT`
        // always has the final one.
        let self_ports = daemon_config
            .port
            .as_ref()
            .map(|p| p.expect.clone())
            .unwrap_or_default();
        let self_state = DaemonTemplateState {
            ports: self_ports,
            id: id.qualified(),
            name: id.name().to_string(),
            namespace: id.namespace().to_string(),
            slug: crate::pitchfork_toml::PitchforkToml::find_slug_for_daemon_in_registry(
                id,
                &global_slugs,
            ),
            host: host_of(id, daemon_config),
            dir,
            declared_url: daemon_config.url.clone(),
            instance: daemon_config.instance.clone(),
        };

        // A daemon that is configured without any port (none, or `port = []`) has no resolved ports to
        // appear in `resolved_daemons`, yet a `url` it declares doesn't need
        // one. A daemon that has a port but hasn't resolved it (not started, or
        // in the same level) stays out, so referencing it still fails. Keep it
        // referenceable, so a dependent renders the same however it was started.
        let portless_with_url = daemon_configs
            .iter()
            .filter(|(dep_id, config)| {
                config.url.is_some()
                    && config.port.as_ref().is_none_or(|p| p.expect.is_empty())
                    && !resolved_daemons.contains_key(*dep_id)
            })
            .map(|(dep_id, _)| (dep_id, Vec::new()));

        // Qualified keys first: a short name in this namespace wins over the
        // qualified key of another namespace that reads the same, whatever
        // the order of `depends`.
        let mut qualified_states = HashMap::new();
        // By id for `as` names: two ids can share a qualified key, such as
        // `app/t.0.api` and `app.t/0.api`.
        let mut states_by_id: HashMap<&DaemonId, DaemonTemplateState> = HashMap::new();
        let mut short_names = Vec::new();
        let mut siblings = Vec::new();
        for (dep_id, ports) in resolved_daemons
            .iter()
            .map(|(dep_id, ports)| (dep_id, ports.clone()))
            .chain(portless_with_url)
        {
            if let Some(config) = daemon_configs.get(dep_id) {
                let dep_effective_user = config.effective_user();
                let dep_dir = crate::ipc::batch::resolve_daemon_dir(
                    config.dir.as_deref(),
                    config.path.as_deref(),
                    dep_effective_user.as_deref(),
                );
                let state = DaemonTemplateState {
                    ports,
                    id: dep_id.qualified(),
                    name: dep_id.name().to_string(),
                    namespace: dep_id.namespace().to_string(),
                    slug: crate::pitchfork_toml::PitchforkToml::find_slug_for_daemon_in_registry(
                        dep_id,
                        &global_slugs,
                    ),
                    host: host_of(dep_id, config),
                    dir: dep_dir,
                    declared_url: config.url.clone(),
                    instance: config.instance.clone(),
                };

                // Short names are only valid within the current namespace.
                if dep_id.namespace() == id.namespace() {
                    short_names.push((dep_id.name().to_string(), state.clone()));
                    if let Some(name) = sibling_name(daemon_config, dep_id, config) {
                        siblings.push((name.to_string(), state.clone()));
                    }
                }

                // Register with qualified key (namespace.name) for all namespaces.
                qualified_states.insert(qualified_key(dep_id), state.clone());
                states_by_id.insert(dep_id, state);
            }
        }

        let mut daemon_states = qualified_states;
        daemon_states.extend(short_names);

        // In a copy of a daemon template, the other daemons of its instance go
        // by their template names, over regular daemons of the same name. A
        // template name stays taken while its copy has no resolved port, so
        // it fails to render rather than naming the regular daemon.
        for (other_id, other) in daemon_configs {
            if other_id.namespace() == id.namespace()
                && let Some(name) = sibling_name(daemon_config, other_id, other)
            {
                daemon_states.remove(name);
            }
        }
        daemon_states.extend(siblings);

        // Names the daemon chose for its dependencies with `depends = [{ id, as }]`.
        for (alias, dep_id) in &daemon_config.depends_as {
            if let Some(state) = states_by_id.get(dep_id).cloned() {
                daemon_states.insert(alias.clone(), state);
            }
        }

        Self {
            self_state,
            daemon_states,
            env: None,
            instance: daemon_config.instance.clone(),
        }
    }

    /// Set the rendered environment variables to expose as `env` in templates.
    ///
    /// Call this **after** rendering env values so that other fields (`run`,
    /// `hooks`, `ready_*`) can reference `{{ env.X }}` with the final value.
    pub fn set_env(&mut self, env: IndexMap<String, String>) {
        self.env = Some(env);
    }

    /// Convert this context into a Tera Context for rendering.
    pub fn to_tera_context(&self) -> tera::Context {
        let mut ctx = tera::Context::new();
        for (key, value) in self.to_json_map() {
            ctx.insert(key, &value);
        }
        ctx
    }

    /// The variables templates can reference, as JSON.
    fn to_json_map(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut map = serde_json::Map::new();
        let mut insert = |key: &str, value: serde_json::Value| {
            map.insert(key.to_string(), value);
        };

        // Self variables
        insert("name", self.self_state.name.clone().into());
        insert("namespace", self.self_state.namespace.clone().into());
        insert("id", self.self_state.id.clone().into());
        insert("slug", serde_json::json!(self.self_state.slug));
        insert("host", serde_json::json!(self.self_state.hostname()));
        insert("port", serde_json::json!(self.self_state.port()));
        insert("ports", serde_json::json!(self.self_state.ports));
        insert(
            "dir",
            self.self_state.dir.to_string_lossy().to_string().into(),
        );
        // Null outside a daemon template, so `{% if instance %}` works anywhere.
        insert(
            "instance",
            serde_json::json!(self.instance.as_ref().map(|i| &i.name)),
        );
        insert(
            "instance_index",
            serde_json::json!(self.instance.as_ref().map(|i| i.index)),
        );

        // Daemons
        let mut daemons_map = serde_json::Map::new();
        for (name, state) in &self.daemon_states {
            if daemons_map.contains_key(name) {
                continue;
            }
            daemons_map.insert(name.clone(), daemon_state_to_json(state));
        }
        insert("daemons", serde_json::Value::Object(daemons_map));

        // Settings
        let s = settings();
        insert(
            "settings",
            serde_json::json!({
                "proxy": {
                    "enable": s.proxy.enable,
                    "tld": s.proxy.tld,
                    "port": s.proxy.port,
                    "https": s.proxy.https,
                }
            }),
        );

        // Always expose proxy_url so templates can distinguish an unroutable daemon
        // via a strict null value instead of an undefined-variable error.
        let proxy_url = crate::proxy::build_proxy_url(self.self_state.host.as_deref(), &s);
        insert("proxy_url", serde_json::json!(proxy_url));
        // `url` is the proxy URL, or the one the daemon declares when the proxy
        // doesn't serve it. `proxy_url` stays the proxy's alone.
        insert("url", serde_json::json!(self.self_state.url()));

        // Rendered env for this daemon (set via set_env after env rendering)
        if let Some(ref env) = self.env {
            let env: serde_json::Map<String, serde_json::Value> = env
                .iter()
                .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
                .collect();
            insert("env", serde_json::Value::Object(env));
        }

        map
    }
}

/// The template name of `other` when it is a copy in the same daemon template
/// instance as `own`: `api` for `workers.1.api` seen from `workers.1.web`.
fn sibling_name<'a>(
    own: &PitchforkTomlDaemon,
    other_id: &'a DaemonId,
    other: &PitchforkTomlDaemon,
) -> Option<&'a str> {
    let (own, other) = (own.instance.as_ref()?, other.instance.as_ref()?);
    if own.template != other.template || own.name != other.name {
        return None;
    }
    other_id
        .name()
        .strip_prefix(&format!("{}.{}.", other.template, other.name))
}

fn daemon_state_to_json(state: &DaemonTemplateState) -> serde_json::Value {
    serde_json::json!({
        "port": state.port(),
        "ports": state.ports,
        "id": state.id,
        "name": state.name,
        "namespace": state.namespace,
        "slug": state.slug,
        "host": state.hostname(),
        "url": state.url(),
        "dir": state.dir.to_string_lossy(),
    })
}

/// Convert a DaemonId into a template key using `namespace.name` format.
/// E.g. `myproj/redis` -> `myproj.redis`
fn qualified_key(id: &DaemonId) -> String {
    format!("{}.{}", id.namespace(), id.name())
}

// ---------------------------------------------------------------------------
// Env merge + render helpers
// ---------------------------------------------------------------------------

/// Merge top-level env with per-daemon env. Per-daemon values win on conflicts.
pub(crate) fn merge_env(
    top: Option<&IndexMap<String, String>>,
    daemon: Option<&IndexMap<String, String>>,
) -> Option<IndexMap<String, String>> {
    match (top, daemon) {
        (None, None) => None,
        (Some(t), None) => Some(t.clone()),
        (None, Some(d)) => Some(d.clone()),
        (Some(t), Some(d)) => {
            let mut merged = t.clone();
            for (k, v) in d {
                merged.insert(k.clone(), v.clone());
            }
            Some(merged)
        }
    }
}

/// The daemon's own env with its `env_file` variables underneath: inline `env`
/// wins over the files, and later files win over earlier ones. Relative paths
/// resolve from the project directory (the same base as `dir`), and
/// missing files are skipped so a git-ignored `.env.local` stays optional.
pub fn daemon_env_with_files(
    daemon: &PitchforkTomlDaemon,
) -> Result<Option<IndexMap<String, String>>, RenderError> {
    if daemon.env_file.is_empty() {
        return Ok(daemon.env.clone());
    }
    let base = daemon
        .path
        .as_deref()
        .and_then(crate::pitchfork_toml::project_dir_for_config);
    let inline = daemon.env.clone().unwrap_or_default();
    // Same user as `dir`: the daemon's own, else `settings.supervisor.user`.
    let user = daemon.effective_user();
    let mut merged = IndexMap::new();
    for file in &daemon.env_file {
        let expanded = crate::env::expand_tilde_for_user(file, user.as_deref());
        let path = match base.as_deref() {
            Some(base) => base.join(expanded),
            None => expanded,
        };
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(RenderError::EnvFile {
                    path,
                    message: e.to_string(),
                });
            }
        };
        // `${VAR}` sees everything loaded from earlier files and the inline env, which wins.
        // Inline goes last because the parser keeps the last value for a repeated key.
        let outer = merged
            .iter()
            .chain(inline.iter())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<Vec<_>>();
        let vars = mise_dotenv::parse(
            content.strip_prefix('\u{feff}').unwrap_or(&content),
            true,
            outer,
        )
        .map_err(|e| RenderError::EnvFile {
            path: path.clone(),
            message: e.to_string(),
        })?;
        merged.extend(vars);
    }
    merged.extend(inline);
    Ok(Some(merged))
}

/// Merge top-level and per-daemon env, render template values, and return the
/// rendered env. Used by hook rendering where the daemon config is not mutated.
///
/// Env values are rendered with a context that does **not** include `env`
/// itself, preventing self-reference cycles. Callers that want `{{ env.X }}`
/// available in subsequent rendering should set the result on the context via
/// [`TemplateContext::set_env`].
pub fn render_env(
    top_env: Option<&IndexMap<String, String>>,
    daemon_env: Option<&IndexMap<String, String>>,
    context: &TemplateContext,
) -> Result<Option<IndexMap<String, String>>, RenderError> {
    let Some(merged) = merge_env(top_env, daemon_env) else {
        return Ok(None);
    };
    let mut renderer = TemplateRenderer::new(context);
    let rendered: IndexMap<String, String> = merged
        .iter()
        .map(|(k, v)| Ok((k.clone(), renderer.render(v)?)))
        .collect::<Result<_, _>>()?;
    Ok(Some(rendered))
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// Render a Tera template string with the given context.
///
/// Returns the rendered string, or an error describing what went wrong.
/// Fast path: strings without `{{` or `{%` are returned as-is.
pub fn render_template(template: &str, context: &TemplateContext) -> Result<String, RenderError> {
    TemplateRenderer::new(context).render(template)
}

/// Render all template-enabled fields of a daemon config.
///
/// Top-level `env` (from `[env]` in pitchfork.toml) is merged into the daemon's
/// own `env` as defaults — per-daemon values win on key conflicts. Env values
/// are rendered first (with a context that excludes `env` itself, preventing
/// self-reference cycles), then the rendered env is exposed as `{{ env.X }}`
/// for the remaining fields (`run`, `hooks`, `ready_*`).
///
/// Modifies the config in place. Returns the first error encountered from
/// non-hook fields (`run`, `env`, `ready_*`). Hook template errors are
/// logged as warnings and the hook is set to `None` — hooks are re-rendered
/// at fire time via `fire_hook`, so pre-rendered hook strings are unused.
pub fn render_daemon_templates(
    config: &mut PitchforkTomlDaemon,
    context: &mut TemplateContext,
    top_env: Option<&IndexMap<String, String>>,
) -> Result<(), RenderError> {
    render_daemon_templates_with(config, context, top_env, runs_under_mise)
}

/// [`render_daemon_templates`] with the decision whether `mise x` will wrap the
/// daemon given, so a test does not depend on a mise installation.
fn render_daemon_templates_with(
    config: &mut PitchforkTomlDaemon,
    context: &mut TemplateContext,
    top_env: Option<&IndexMap<String, String>>,
    runs_under_mise: impl Fn(&PitchforkTomlDaemon) -> bool,
) -> Result<(), RenderError> {
    // Phase 1: merge top-level env into the daemon's env (per-daemon wins) and
    // render env values. `env` is NOT yet in the context, so env values cannot
    // reference {{ env.* }} (preventing cycles). render_env builds its own
    // short-lived renderer without env in scope.
    let daemon_env = daemon_env_with_files(config)?;
    let rendered_env = render_env(top_env, daemon_env.as_ref(), context)?;
    config.env = rendered_env;
    // Phase 2: expose the rendered env on the context as the authoritative
    // state, so to_tera_context() (used by TemplateRenderer::new) includes it.
    if let Some(ref env) = config.env {
        context.set_env(env.clone());
    }

    let mut renderer = TemplateRenderer::new(context);

    // In the argv form each argument is rendered on its own, so a rendered
    // value with spaces stays one argument.
    //
    // A command that `mise x` wraps can reference variables only mise knows, such
    // as `{{ vars.name }}` from mise.toml. When this context cannot render such a
    // command it is passed through unrendered, and `mise x` renders it with this
    // context plus its own, or reports the error itself.
    let mut defers_to_mise = None;
    let mut deferred = false;
    config.run = config.run.try_map(|arg| match renderer.render(arg) {
        Ok(rendered) => Ok(rendered),
        Err(err) => {
            if *defers_to_mise.get_or_insert_with(|| runs_under_mise(config)) {
                deferred = true;
                Ok(arg.to_string())
            } else {
                Err(err)
            }
        }
    })?;
    config.deferred_template_context =
        deferred.then(|| serde_json::Value::Object(context.to_json_map()).to_string());

    if let Some(ref hooks) = config.hooks {
        let rendered = crate::config_types::PitchforkTomlHooks {
            on_ready: hooks
                .on_ready
                .as_deref()
                .and_then(|t| renderer.render(t).ok()),
            on_fail: hooks
                .on_fail
                .as_deref()
                .and_then(|t| renderer.render(t).ok()),
            on_retry: hooks
                .on_retry
                .as_deref()
                .and_then(|t| renderer.render(t).ok()),
            on_stop: hooks
                .on_stop
                .as_deref()
                .and_then(|t| renderer.render(t).ok()),
            on_exit: hooks
                .on_exit
                .as_deref()
                .and_then(|t| renderer.render(t).ok()),
            on_output: hooks.on_output.as_ref().and_then(|hook| {
                renderer
                    .render(&hook.run)
                    .ok()
                    .map(|run| crate::config_types::OnOutputHook {
                        run,
                        filter: hook.filter.clone(),
                        regex: hook.regex.clone(),
                        debounce: hook.debounce.clone(),
                    })
            }),
        };
        config.hooks = Some(rendered);
    }

    if let Some(ref cmd) = config.ready_cmd {
        config.ready_cmd = Some(crate::pitchfork_toml::ReadyCmd {
            // Each argument of the argv form is rendered on its own and stays
            // one argument, as for `run`.
            run: cmd.run.try_map(|arg| renderer.render(arg))?,
            timeout: cmd.timeout,
        });
    }

    if let Some(ref hc) = config.health_cmd {
        config.health_cmd = Some(crate::pitchfork_toml::HealthCmd {
            // As for `ready_cmd`, each argument of the argv form is rendered
            // on its own and stays one argument.
            run: hc.run.try_map(|arg| renderer.render(arg))?,
            interval: hc.interval,
            timeout: hc.timeout,
            retries: hc.retries,
        });
    }

    if let Some(ref http) = config.health_http {
        let mut http = http.clone();
        http.url = renderer.render(&http.url)?;
        config.health_http = Some(http);
    }

    if let Some(ref health_port) = config.health_port
        && let Some(ref template) = health_port.template
    {
        let rendered = renderer.render(template)?;
        let port = rendered
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| RenderError::InvalidPort {
                field: "health_port",
                template: template.clone(),
                rendered: rendered.clone(),
            })?;
        config.health_port = Some(crate::config_types::HealthPort {
            port: Some(port),
            template: None,
            interval: health_port.interval,
            retries: health_port.retries,
            timeout: health_port.timeout,
        });
    }

    if let Some(ref output) = config.ready_output {
        let pattern = renderer.render(&output.pattern)?;
        config.ready_output = Some(crate::config_types::ReadyOutput {
            pattern,
            timeout: output.timeout,
        });
    }

    if let Some(ref http) = config.ready_http {
        let mut http = http.clone();
        http.url = renderer.render(&http.url)?;
        config.ready_http = Some(http);
    }

    if let Some(ref ready_port) = config.ready_port
        && let Some(ref template) = ready_port.template
    {
        let rendered = renderer.render(template)?;
        let port = rendered
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| RenderError::InvalidPort {
                field: "ready_port",
                template: template.clone(),
                rendered: rendered.clone(),
            })?;
        config.ready_port = Some(crate::config_types::ReadyPort {
            port: Some(port),
            template: None,
            timeout: ready_port.timeout,
        });
    }

    Ok(())
}

/// Environment variable carrying the template context to the `mise x` wrapper of a
/// daemon whose command it has to finish rendering.
pub const TEMPLATE_CONTEXT_ENV: &str = "PITCHFORK_TEMPLATE_CONTEXT";

/// Whether `mise x` is meant to wrap this daemon's command, which is what can finish
/// rendering a command this context could not. Whether the binary can be found is
/// decided at launch, by the supervisor that looks for it: a client rendering the
/// command may not see the same installation.
fn runs_under_mise(config: &PitchforkTomlDaemon) -> bool {
    mise_enabled(config)
}

/// Whether the daemon asks for `mise x`: its own `mise`, else `general.mise` as set
/// for the daemon's project. A start that does not go through a client's request
/// must use this same answer, or it would launch without the wrapper that a
/// deferred command needs.
pub(crate) fn mise_enabled(config: &PitchforkTomlDaemon) -> bool {
    config.mise.unwrap_or_else(|| {
        let dir = crate::ipc::batch::resolve_config_base_dir(config.path.as_deref());
        crate::settings::Settings::load_from_dir(&dir).general.mise
    })
}

/// Render a `worktree_label` for the linked worktree at `worktree`.
///
/// The template sees only the worktree's location, so the same committed
/// config gives each checkout its own label, and the result does not depend on
/// which process resolves it (the supervisor, `pitchfork proxy status` run from
/// another checkout, or a CLI started from that worktree):
///
/// - `worktree.name`: the worktree directory's name
/// - `worktree.parent`: the name of the directory containing it
/// - `worktree.path`: its absolute path
pub fn render_worktree_label(
    template: &str,
    worktree: &std::path::Path,
) -> tera::TeraResult<String> {
    render_worktree_template("worktree_label", template, worktree)
}

/// Render a `worktree_namespace`, which sees the same variables as
/// `worktree_label` for the same reason.
pub fn render_worktree_namespace(
    template: &str,
    worktree: &std::path::Path,
) -> tera::TeraResult<String> {
    render_worktree_template("worktree_namespace", template, worktree)
}

fn render_worktree_template(
    key: &str,
    template: &str,
    worktree: &std::path::Path,
) -> tera::TeraResult<String> {
    let name = |p: &std::path::Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let mut wt = HashMap::new();
    wt.insert("name", name(worktree));
    wt.insert("parent", worktree.parent().map(name).unwrap_or_default());
    wt.insert("path", worktree.to_string_lossy().into_owned());
    let mut ctx = tera::Context::new();
    ctx.insert("worktree", &wt);
    let mut tera = new_tera();
    tera.add_raw_template(key, template)?;
    tera.render(key, &ctx)
}

fn contains_template_syntax(template: &str) -> bool {
    template.contains("{{") || template.contains("{%") || template.contains("{#")
}

fn new_tera() -> tera::Tera {
    let mut tera = tera::Tera::default();
    tera.register_filter(
        "default",
        |value: &tera::Value,
         kwargs: tera::Kwargs,
         _: &tera::State|
         -> tera::TeraResult<tera::Value> {
            let default_val = kwargs.must_get::<tera::Value>("value")?;
            let boolean = kwargs.get::<bool>("boolean")?.unwrap_or_default();
            if value.is_undefined() || value.is_none() || (boolean && !value.is_truthy()) {
                Ok(default_val)
            } else {
                Ok(value.clone())
            }
        },
    );
    register_mise_filters(&mut tera);
    tera
}

/// Register the mise template filters whose result depends only on their input.
///
/// Names, arguments and results match mise's, so an expression can move between
/// `mise.toml` and `pitchfork.toml`. Filters that read files, the clock, the
/// environment or a random source are left out: a `worktree_label` must render
/// the same in every process. So is `quote`, whose result depends on the shell.
fn register_mise_filters(tera: &mut tera::Tera) {
    use heck::{
        ToKebabCase, ToLowerCamelCase, ToShoutyKebabCase, ToShoutySnakeCase, ToSnakeCase,
        ToUpperCamelCase,
    };
    use std::path::Path;
    use tera::{Kwargs, State, TeraResult, Value};

    tera.register_filter(
        "hash",
        |s: &str, kwargs: Kwargs, _: &State| -> TeraResult<String> {
            let mut hash = match kwargs.get::<&str>("algorithm")?.unwrap_or("sha256") {
                "sha256" => xx::hash::sha256(s.as_bytes()),
                "blake3" => xx::hash::blake3(s.as_bytes()),
                other => {
                    return Err(tera::Error::message(format!(
                        "unknown hash algorithm: {other}"
                    )));
                }
            };
            if let Some(len) = kwargs.get::<usize>("len")? {
                // The digest is hex, so every byte is a character.
                hash.truncate(len);
            }
            Ok(hash)
        },
    );

    tera.register_filter("format", tera_contrib::format::format);
    tera.register_filter("json_encode", tera_contrib::json::json_encode);
    tera.register_filter(
        "regex_replace",
        tera_contrib::regex::RegexReplace::default(),
    );
    tera.register_filter("slug", tera_contrib::slug::slug);
    tera.register_filter("slugify", tera_contrib::slug::slug);
    tera.register_filter("urlencode", tera_contrib::urlencode::urlencode);
    tera.register_filter(
        "urlencode_strict",
        tera_contrib::urlencode::urlencode_strict,
    );
    tera.register_filter("b64_encode", tera_contrib::base64::b64_encode);
    tera.register_filter("b64_decode", tera_contrib::base64::b64_decode);

    let mut string_filter = |name: &'static str, f: fn(&str) -> String| {
        tera.register_filter(name, move |s: &str, _: Kwargs, _: &State| f(s));
    };
    string_filter("kebabcase", |s| s.to_kebab_case());
    string_filter("lowercamelcase", |s| s.to_lower_camel_case());
    string_filter("uppercamelcase", |s| s.to_upper_camel_case());
    string_filter("snakecase", |s| s.to_snake_case());
    string_filter("shoutysnakecase", |s| s.to_shouty_snake_case());
    string_filter("shoutykebabcase", |s| s.to_shouty_kebab_case());

    // A path without the requested part gives an empty string.
    fn lossy(part: Option<&std::ffi::OsStr>) -> String {
        part.map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
    string_filter("dirname", |s| {
        lossy(Path::new(s).parent().map(Path::as_os_str))
    });
    string_filter("basename", |s| lossy(Path::new(s).file_name()));
    string_filter("extname", |s| lossy(Path::new(s).extension()));
    string_filter("file_stem", |s| lossy(Path::new(s).file_stem()));
    tera.register_filter(
        "join_path",
        |parts: &[Value], _: Kwargs, _: &State| -> TeraResult<String> {
            parts
                .iter()
                .map(Value::as_str)
                .collect::<Option<PathBuf>>()
                .map(|p| p.to_string_lossy().into_owned())
                .ok_or_else(|| tera::Error::message("join_path input must be an array of strings"))
        },
    );
}

struct TemplateRenderer {
    tera: tera::Tera,
    context: tera::Context,
    next_template_id: usize,
}

impl TemplateRenderer {
    fn new(context: &TemplateContext) -> Self {
        Self {
            tera: new_tera(),
            context: context.to_tera_context(),
            next_template_id: 0,
        }
    }

    fn add_template(&mut self, template: &str) -> Result<String, RenderError> {
        let template_name = format!("config_{}", self.next_template_id);
        self.next_template_id += 1;
        self.tera
            .add_raw_template(&template_name, template)
            .map_err(|e| RenderError::TemplateSyntax {
                template: template.to_string(),
                source: e,
            })?;
        Ok(template_name)
    }

    fn render(&mut self, template: &str) -> Result<String, RenderError> {
        if !contains_template_syntax(template) {
            return Ok(template.to_string());
        }

        let template_name = self.add_template(template)?;

        self.tera
            .render(&template_name, &self.context)
            .map_err(|e| RenderError::RenderFailed {
                template: template.to_string(),
                source: e,
            })
    }
}

// ---------------------------------------------------------------------------
// RenderError
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("template syntax error in {template:?}: {source}")]
    TemplateSyntax {
        template: String,
        source: tera::Error,
    },
    #[error("template render failed for {template:?}: {source}")]
    RenderFailed {
        template: String,
        source: tera::Error,
    },
    #[error("failed to load env_file {}: {message}", path.display())]
    EnvFile {
        path: std::path::PathBuf,
        message: String,
    },
    #[error(
        "{field} template {template:?} rendered to {rendered:?}, expected a port number (1-65535)"
    )]
    InvalidPort {
        field: &'static str,
        template: String,
        rendered: String,
    },
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn make_daemon_config(run: &str) -> PitchforkTomlDaemon {
        PitchforkTomlDaemon {
            run: run.into(),
            ..Default::default()
        }
    }

    fn make_context_with_daemon(name: &str, ports: Vec<u16>) -> TemplateContext {
        let id = DaemonId::new("myproj", name);
        let config = make_daemon_config("echo");
        let mut resolved = HashMap::new();
        resolved.insert(id.clone(), ports);
        let mut configs = IndexMap::new();
        configs.insert(id.clone(), make_daemon_config("echo"));
        TemplateContext::new(
            &DaemonId::new("myproj", "self"),
            &config,
            &resolved,
            &configs,
        )
    }

    #[test]
    fn test_no_template_passthrough() {
        let ctx = make_context_with_daemon("redis", vec![6379]);
        assert_eq!(render_template("hello world", &ctx).unwrap(), "hello world");
    }

    #[test]
    fn test_self_variables() {
        let id = DaemonId::new("myproj", "api");
        let config = make_daemon_config("echo");
        let ctx = TemplateContext::new(&id, &config, &HashMap::new(), &IndexMap::new());

        assert_eq!(render_template("{{ name }}", &ctx).unwrap(), "api");
        assert_eq!(render_template("{{ namespace }}", &ctx).unwrap(), "myproj");
        assert_eq!(render_template("{{ id }}", &ctx).unwrap(), "myproj/api");
    }

    #[test]
    fn test_daemon_port_reference() {
        let ctx = make_context_with_daemon("redis", vec![6379]);
        assert_eq!(
            render_template("{{ daemons.redis.port }}", &ctx).unwrap(),
            "6379"
        );
    }

    #[test]
    fn test_daemon_ports_array() {
        let ctx = make_context_with_daemon("redis", vec![6379, 6380]);
        assert_eq!(
            render_template("{{ daemons.redis.ports[0] }}", &ctx).unwrap(),
            "6379"
        );
        assert_eq!(
            render_template("{{ daemons.redis.ports[1] }}", &ctx).unwrap(),
            "6380"
        );
    }

    #[test]
    fn test_daemon_qualified_name() {
        let ctx = make_context_with_daemon("redis", vec![6379]);
        assert_eq!(
            render_template("{{ daemons[\"myproj.redis\"].port }}", &ctx).unwrap(),
            "6379"
        );
    }

    #[test]
    fn test_template_instance_variables_and_sibling_name() {
        // A copy of a daemon template: `api` is its own instance's api, even
        // with a regular `api` daemon in the namespace, and `db` is its
        // instance's db although `web` only depends on `api`.
        let copy = |name: &str| {
            let mut config = make_daemon_config("echo");
            config.instance = Some(TemplateInstance {
                template: "w".into(),
                name: "feat".into(),
                index: 2,
            });
            (DaemonId::new("app", format!("w.feat.{name}")), config)
        };
        let (self_id, mut self_config) = copy("web");
        let (api, mut api_config) = copy("api");
        let (db, db_config) = copy("db");
        let (_, mut other_db_config) = copy("db");
        let other_db = DaemonId::new("app", "w.main.db");
        other_db_config.instance.as_mut().unwrap().name = "main".into();
        let shared = DaemonId::new("app", "api");
        self_config.depends = vec![api.clone()];
        api_config.url = Some("https://{{ instance }}-{{ instance_index }}.example.test".into());

        let resolved = HashMap::from([
            (api.clone(), vec![4002]),
            (db.clone(), vec![5002]),
            (other_db.clone(), vec![5001]),
            (shared.clone(), vec![3000]),
        ]);
        let configs = IndexMap::from([
            (api, api_config),
            (db, db_config),
            (other_db, other_db_config),
            (shared, make_daemon_config("echo")),
        ]);
        let ctx = TemplateContext::new(&self_id, &self_config, &resolved, &configs);

        assert_eq!(
            render_template("{{ instance }}-{{ instance_index }}", &ctx).unwrap(),
            "feat-2"
        );
        assert_eq!(
            render_template("{{ daemons.api.port }}", &ctx).unwrap(),
            "4002"
        );
        assert_eq!(
            render_template("{{ daemons.db.port }}", &ctx).unwrap(),
            "5002"
        );
        assert_eq!(
            render_template("{{ daemons.api.url }}", &ctx).unwrap(),
            "https://feat-2.example.test"
        );

        let plain = make_context_with_daemon("redis", vec![6379]);
        assert_eq!(
            render_template("{% if instance %}copy{% else %}plain{% endif %}", &plain).unwrap(),
            "plain"
        );
    }

    #[test]
    fn test_unresolved_sibling_hides_a_regular_daemon_of_the_same_name() {
        let copy = |name: &str| {
            let mut config = make_daemon_config("echo");
            config.instance = Some(TemplateInstance {
                template: "stack".into(),
                name: "green".into(),
                index: 1,
            });
            (DaemonId::new("app", format!("stack.green.{name}")), config)
        };
        let (self_id, self_config) = copy("web");
        let (api, api_config) = copy("api");
        let shared = DaemonId::new("app", "api");
        let resolved = HashMap::from([(shared.clone(), vec![3000])]);
        let configs = IndexMap::from([(api, api_config), (shared, make_daemon_config("echo"))]);
        let ctx = TemplateContext::new(&self_id, &self_config, &resolved, &configs);

        assert!(render_template("{{ daemons.api.port }}", &ctx).is_err());
        assert_eq!(
            render_template("{{ daemons[\"app.api\"].port }}", &ctx).unwrap(),
            "3000"
        );
    }

    #[test]
    fn test_as_name_resolves_by_id_not_by_qualified_key() {
        // `app/t.0.api` and `app.t/0.api` both read `app.t.0.api`.
        let local = DaemonId::new("app", "t.0.api");
        let foreign = DaemonId::new("app.t", "0.api");
        for order in [[&local, &foreign], [&foreign, &local]] {
            let mut config = make_daemon_config("echo");
            config.depends = order.iter().map(|id| (*id).clone()).collect();
            config.depends_as = IndexMap::from([("external".to_string(), foreign.clone())]);
            let resolved =
                HashMap::from([(local.clone(), vec![4000]), (foreign.clone(), vec![5000])]);
            let configs = order
                .iter()
                .map(|id| ((*id).clone(), make_daemon_config("echo")))
                .collect();
            let ctx =
                TemplateContext::new(&DaemonId::new("app", "web"), &config, &resolved, &configs);
            assert_eq!(
                render_template("{{ daemons.external.port }}", &ctx).unwrap(),
                "5000"
            );
        }
    }

    #[test]
    fn test_short_name_wins_over_a_qualified_key_that_reads_the_same() {
        // `app/workers.0.api` and `workers/0.api` both read `workers.0.api`.
        let local = DaemonId::new("app", "workers.0.api");
        let foreign = DaemonId::new("workers", "0.api");
        for order in [[&local, &foreign], [&foreign, &local]] {
            let mut config = make_daemon_config("echo");
            config.depends = order.iter().map(|id| (*id).clone()).collect();
            let resolved =
                HashMap::from([(local.clone(), vec![4000]), (foreign.clone(), vec![5000])]);
            let configs = order
                .iter()
                .map(|id| ((*id).clone(), make_daemon_config("echo")))
                .collect();
            let ctx =
                TemplateContext::new(&DaemonId::new("app", "web"), &config, &resolved, &configs);
            assert_eq!(
                render_template("{{ daemons[\"workers.0.api\"].port }}", &ctx).unwrap(),
                "4000"
            );
        }
    }

    #[test]
    fn test_depends_as_gives_local_name() {
        let self_id = DaemonId::new("app", "api");
        let other_id = DaemonId::new("search-bd9126f3bbca47d", "app");
        let mut self_config = make_daemon_config("echo");
        self_config.depends = vec![other_id.clone()];
        self_config
            .depends_as
            .insert("search".to_string(), other_id.clone());

        let mut resolved = HashMap::new();
        resolved.insert(other_id.clone(), vec![8080]);
        let mut configs = IndexMap::new();
        configs.insert(other_id.clone(), make_daemon_config("echo"));

        let ctx = TemplateContext::new(&self_id, &self_config, &resolved, &configs);

        assert_eq!(
            render_template("{{ daemons.search.port }}", &ctx).unwrap(),
            "8080"
        );
        assert_eq!(
            render_template("{{ daemons[\"search-bd9126f3bbca47d.app\"].port }}", &ctx).unwrap(),
            "8080"
        );
    }

    #[test]
    fn test_short_name_only_matches_current_namespace() {
        let self_id = DaemonId::new("app", "api");
        let self_config = make_daemon_config("echo");
        let other_id = DaemonId::new("infra", "redis");

        let mut resolved = HashMap::new();
        resolved.insert(other_id.clone(), vec![6379]);

        let mut configs = IndexMap::new();
        configs.insert(other_id.clone(), make_daemon_config("echo"));

        let ctx = TemplateContext::new(&self_id, &self_config, &resolved, &configs);

        assert!(render_template("{{ daemons.redis.port }}", &ctx).is_err());
        assert_eq!(
            render_template("{{ daemons[\"infra.redis\"].port }}", &ctx).unwrap(),
            "6379"
        );
    }

    #[test]
    fn test_settings_reference() {
        let ctx = make_context_with_daemon("redis", vec![6379]);
        let result = render_template("{{ settings.proxy.tld }}", &ctx).unwrap();
        // Default TLD is "localhost"
        assert_eq!(result, "localhost");
    }

    #[test]
    fn test_undefined_variable_error() {
        let ctx = make_context_with_daemon("redis", vec![6379]);
        let result = render_template("{{ nonexistent }}", &ctx);
        assert!(result.is_err());
    }

    #[test]
    fn test_comment_only_template_is_parsed() {
        let ctx = make_context_with_daemon("redis", vec![6379]);
        assert_eq!(
            render_template("before{# hidden #}after", &ctx).unwrap(),
            "beforeafter"
        );
    }

    #[test]
    fn test_proxy_url_is_present_as_null_when_slug_is_missing() {
        let id = DaemonId::new("myproj", "api");
        let config = make_daemon_config("echo");
        let ctx = TemplateContext::new(&id, &config, &HashMap::new(), &IndexMap::new());

        assert_eq!(
            render_template("{{ proxy_url | default(value=\"none\") }}", &ctx).unwrap(),
            "none"
        );
    }

    /// The daemon being rendered and a daemon it references resolve their
    /// hostnames the same way, so `{{ host }}` is never populated while
    /// `{{ daemons.*.host }}` is null — whether or not the proxy is enabled.
    #[test]
    fn test_self_and_referenced_hosts_agree() {
        let id = DaemonId::try_new("myproj", "api").unwrap();
        let config = PitchforkTomlDaemon {
            run: "server".into(),
            port: Some(crate::config_types::PortConfig {
                expect: vec![3000],
                ..Default::default()
            }),
            ..PitchforkTomlDaemon::default()
        };
        let mut configs = IndexMap::new();
        configs.insert(id.clone(), config.clone());
        let mut resolved = HashMap::new();
        resolved.insert(id.clone(), vec![3000]);

        let ctx = TemplateContext::new(&id, &config, &resolved, &configs);
        assert_eq!(
            ctx.self_state.host,
            ctx.daemon_states.get("api").unwrap().host
        );
    }

    fn unproxied_with_url(url: &str, expect: Vec<u16>) -> PitchforkTomlDaemon {
        PitchforkTomlDaemon {
            run: "server".into(),
            proxy: Some(crate::config_types::ProxyConfig::Disabled),
            url: Some(url.to_string()),
            port: Some(crate::config_types::PortConfig {
                expect,
                ..Default::default()
            }),
            ..PitchforkTomlDaemon::default()
        }
    }

    #[test]
    fn test_self_port_and_ports() {
        let id = DaemonId::new("myproj", "api");
        let config = unproxied_with_url("x", vec![4300, 4301]);
        let ctx = TemplateContext::new(&id, &config, &HashMap::new(), &IndexMap::new());
        assert_eq!(render_template("{{ port }}", &ctx).unwrap(), "4300");
        assert_eq!(render_template("{{ ports[1] }}", &ctx).unwrap(), "4301");
    }

    #[test]
    fn test_declared_url_is_used_without_the_proxy() {
        let id = DaemonId::new("myproj", "cache");
        let config = unproxied_with_url("redis://127.0.0.1:{{ port }}/0", vec![6380]);
        let ctx = TemplateContext::new(&id, &config, &HashMap::new(), &IndexMap::new());
        assert_eq!(
            render_template("{{ url }}", &ctx).unwrap(),
            "redis://127.0.0.1:6380/0"
        );
        // `proxy_url` stays the proxy's alone.
        assert_eq!(
            render_template("{{ proxy_url | default(value=\"none\") }}", &ctx).unwrap(),
            "none"
        );
    }

    #[test]
    fn test_referenced_declared_url_uses_the_resolved_port() {
        let me = DaemonId::new("myproj", "web");
        let cache = DaemonId::new("myproj", "cache");
        let cache_config = unproxied_with_url("redis://127.0.0.1:{{ port }}/0", vec![6380]);
        let mut configs = IndexMap::new();
        configs.insert(cache.clone(), cache_config);
        // The port was bumped from the configured 6380.
        let mut resolved = HashMap::new();
        resolved.insert(cache, vec![6381]);

        let ctx = TemplateContext::new(&me, &make_daemon_config("echo"), &resolved, &configs);
        assert_eq!(
            render_template("{{ daemons.cache.url }}", &ctx).unwrap(),
            "redis://127.0.0.1:6381/0"
        );
    }

    #[test]
    fn test_portless_daemon_with_declared_url_is_referenceable() {
        let me = DaemonId::new("myproj", "web");
        let db = DaemonId::new("myproj", "db");
        let mut db_config = unproxied_with_url("postgres://db.internal/app", vec![]);
        db_config.port = None;
        let mut configs = IndexMap::new();
        configs.insert(db, db_config);

        // Nothing resolved for `db`, as when boot startup drops portless records.
        let ctx = TemplateContext::new(&me, &make_daemon_config("echo"), &HashMap::new(), &configs);
        assert_eq!(
            render_template("{{ daemons.db.url }}", &ctx).unwrap(),
            "postgres://db.internal/app"
        );
    }

    #[test]
    fn test_daemon_with_an_empty_port_list_keeps_its_declared_url() {
        let me = DaemonId::new("myproj", "web");
        let db = DaemonId::new("myproj", "db");
        let mut configs = IndexMap::new();
        configs.insert(db, unproxied_with_url("postgres://db.internal/app", vec![]));

        let ctx = TemplateContext::new(&me, &make_daemon_config("echo"), &HashMap::new(), &configs);
        assert_eq!(
            render_template("{{ daemons.db.url }}", &ctx).unwrap(),
            "postgres://db.internal/app"
        );
    }

    #[test]
    fn test_proxy_url_wins_over_a_declared_url() {
        let state = DaemonTemplateState {
            ports: vec![4300],
            id: "myproj/api".into(),
            name: "api".into(),
            namespace: "myproj".into(),
            slug: None,
            host: Some("api.myproj".into()),
            dir: PathBuf::new(),
            declared_url: Some("http://127.0.0.1:{{ port }}".into()),
            instance: None,
        };
        let mut on = (*settings()).clone();
        on.proxy.enable = true;
        on.proxy.https = false;
        on.proxy.port = 7777;
        // Pin what the host's config or environment could otherwise change.
        on.proxy.tld = "localhost".into();
        on.proxy.lan = false;
        on.proxy.lan_ip = String::new();
        assert_eq!(
            state.url_with(&on).as_deref(),
            Some("http://api.myproj.localhost:7777")
        );
        let mut off = on.clone();
        off.proxy.enable = false;
        assert_eq!(
            state.url_with(&off).as_deref(),
            Some("http://127.0.0.1:4300")
        );
    }

    #[test]
    fn test_unresolved_daemon_with_a_port_stays_undefined() {
        let me = DaemonId::new("myproj", "web");
        let api = DaemonId::new("myproj", "api");
        let mut configs = IndexMap::new();
        configs.insert(
            api,
            unproxied_with_url("http://127.0.0.1:{{ port }}", vec![4300]),
        );

        let ctx = TemplateContext::new(&me, &make_daemon_config("echo"), &HashMap::new(), &configs);
        assert!(render_template("{{ daemons.api.url }}", &ctx).is_err());
    }

    #[test]
    fn test_unrenderable_declared_url_is_null() {
        let id = DaemonId::new("myproj", "api");
        let config = unproxied_with_url("{{ nope }}", vec![4300]);
        let ctx = TemplateContext::new(&id, &config, &HashMap::new(), &IndexMap::new());
        assert_eq!(
            render_template("{{ url | default(value=\"none\") }}", &ctx).unwrap(),
            "none"
        );
    }

    fn http_url(url: &str, ports: &[u16]) -> Option<String> {
        let config = unproxied_with_url(url, vec![8787]);
        let id = DaemonId::new("myproj", "web");
        declared_http_url(&id, &config, ports, &IndexMap::new())
    }

    #[test]
    fn test_declared_http_url_follows_the_given_port() {
        assert_eq!(
            http_url("http://127.0.0.1:{{ port }}/", &[8790]).as_deref(),
            Some("http://127.0.0.1:8790/")
        );
        assert_eq!(
            http_url("HTTPS://app.test/{{ name }}?a=1#b", &[]).as_deref(),
            Some("https://app.test/web?a=1#b")
        );
    }

    #[test]
    fn test_declared_http_url_refuses_what_a_browser_should_not_open() {
        for url in [
            "javascript:alert(1)",
            " JavaScript:alert(1)",
            "java\nscript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "file:///etc/passwd",
            "redis://127.0.0.1:{{ port }}/0",
            "//example.com/",
            "/relative",
            "127.0.0.1:{{ port }}",
            "http://",
            "{{ nope }}",
            "",
        ] {
            assert_eq!(http_url(url, &[8787]), None, "{url:?}");
        }
        // The port isn't known yet.
        assert_eq!(http_url("http://127.0.0.1:{{ port }}/", &[0]), None);
    }

    #[test]
    fn test_declared_http_url_is_escaped_and_has_no_credentials() {
        assert_eq!(
            http_url("http://me:secret@127.0.0.1:{{ port }}/\"><b>", &[8787]).as_deref(),
            Some("http://127.0.0.1:8787/%22%3E%3Cb%3E")
        );
    }

    #[test]
    fn test_mixed_template_and_literal() {
        let ctx = make_context_with_daemon("redis", vec![6379]);
        assert_eq!(
            render_template("redis://localhost:{{ daemons.redis.port }}/0", &ctx).unwrap(),
            "redis://localhost:6379/0"
        );
    }

    #[test]
    fn test_mise_filters() {
        let ctx = make_context_with_daemon("redis", vec![6379]);
        for (template, expected) in [
            ("{{ 'foo' | hash(len=8) }}", "2c26b46b"),
            (
                "{{ 'foo' | hash }}",
                "2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae",
            ),
            ("{{ 'foo' | hash(algorithm='blake3', len=8) }}", "04e0bb39"),
            ("{{ 7 | format(spec='03') }}", "007"),
            (
                "{{ 'feat/x-12' | regex_replace(pattern='[^0-9]+', rep='') }}",
                "12",
            ),
            ("{{ 'Fix Login!' | slugify }}", "fix-login"),
            ("{{ 'Fix Login!' | slug }}", "fix-login"),
            ("{{ 'a b/c' | urlencode }}", "a%20b/c"),
            ("{{ 'a b/c' | urlencode_strict }}", "a%20b%2Fc"),
            ("{{ 'foo' | b64_encode }}", "Zm9v"),
            ("{{ 'Zm9v' | b64_decode }}", "foo"),
            ("{{ ['a', 1] | json_encode }}", "[\"a\",1]"),
            ("{{ 'fooBar baz' | kebabcase }}", "foo-bar-baz"),
            ("{{ 'foo-bar' | lowercamelcase }}", "fooBar"),
            ("{{ 'foo-bar' | uppercamelcase }}", "FooBar"),
            ("{{ 'fooBar' | snakecase }}", "foo_bar"),
            ("{{ 'fooBar' | shoutysnakecase }}", "FOO_BAR"),
            ("{{ 'fooBar' | shoutykebabcase }}", "FOO-BAR"),
            ("{{ '/a/b/c.txt' | dirname }}", "/a/b"),
            ("{{ '/a/b/c.txt' | basename }}", "c.txt"),
            ("{{ '/a/b/c.txt' | extname }}", "txt"),
            ("{{ '/a/b/c.txt' | file_stem }}", "c"),
            ("{{ '' | dirname }}", ""),
        ] {
            assert_eq!(
                render_template(template, &ctx).unwrap(),
                expected,
                "{template}"
            );
        }
        let joined = std::path::Path::new("a").join("b");
        assert_eq!(
            render_template("{{ ['a', 'b'] | join_path }}", &ctx).unwrap(),
            joined.to_string_lossy()
        );
        assert!(render_template("{{ 'foo' | hash(algorithm='md4') }}", &ctx).is_err());
    }

    #[test]
    fn test_worktree_label_can_hash_the_path() {
        // sha256("/src/app-wt") starts with b090ebb3.
        let label = render_worktree_label(
            "w{{ ((worktree.path | hash(len=8) | int(base=16)) % 1000) | format(spec='03') }}",
            std::path::Path::new("/src/app-wt"),
        )
        .unwrap();
        assert_eq!(label, "w539");
    }

    #[test]
    fn test_render_daemon_templates_run() {
        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "redis-cli -p {{ daemons.redis.port }}".into(),
            ..Default::default()
        };
        render_daemon_templates(&mut config, &mut ctx, None).unwrap();
        assert_eq!(config.run, "redis-cli -p 6379");
    }

    #[test]
    fn test_run_with_unknown_variable_is_deferred_to_mise() {
        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "redis-cli -p {{ daemons.redis.port }} {{ vars.greeting | quote }}".into(),
            ..Default::default()
        };
        render_daemon_templates_with(&mut config, &mut ctx, None, |_| true).unwrap();
        // The whole command is left for `mise x`, which receives the context.
        assert_eq!(
            config.run,
            "redis-cli -p {{ daemons.redis.port }} {{ vars.greeting | quote }}"
        );
        let json: serde_json::Value =
            serde_json::from_str(config.deferred_template_context.as_ref().unwrap()).unwrap();
        assert_eq!(json["daemons"]["redis"]["port"], 6379);
        assert_eq!(json["name"], "self");
    }

    #[test]
    fn test_unknown_variable_is_an_error_without_mise() {
        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "echo {{ vars.greeting }}".into(),
            ..Default::default()
        };
        // mise is off, so nothing could finish it.
        assert!(render_daemon_templates_with(&mut config, &mut ctx, None, |_| false).is_err());
        assert!(config.deferred_template_context.is_none());
    }

    #[test]
    fn test_user_declared_context_variable_is_left_alone() {
        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "redis-cli -p {{ daemons.redis.port }}".into(),
            env: Some(IndexMap::from([(
                TEMPLATE_CONTEXT_ENV.to_string(),
                "mine".to_string(),
            )])),
            ..Default::default()
        };
        render_daemon_templates_with(&mut config, &mut ctx, None, |_| true).unwrap();
        // Not a deferral, and the user's own value is untouched.
        assert!(config.deferred_template_context.is_none());
        assert_eq!(config.env.as_ref().unwrap()[TEMPLATE_CONTEXT_ENV], "mine");
    }

    #[test]
    fn test_known_variables_are_not_deferred() {
        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "redis-cli -p {{ daemons.redis.port }}".into(),
            ..Default::default()
        };
        render_daemon_templates_with(&mut config, &mut ctx, None, |_| true).unwrap();
        assert_eq!(config.run, "redis-cli -p 6379");
        assert!(config.deferred_template_context.is_none());
    }

    #[test]
    fn test_missing_nested_variable_is_deferred_when_env_is_defined() {
        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "echo {{ env.MISE_ONLY }}".into(),
            env: Some(IndexMap::from([("OWN".to_string(), "x".to_string())])),
            ..Default::default()
        };
        render_daemon_templates_with(&mut config, &mut ctx, None, |_| true).unwrap();
        assert_eq!(config.run, "echo {{ env.MISE_ONLY }}");
        let json: serde_json::Value =
            serde_json::from_str(config.deferred_template_context.as_ref().unwrap()).unwrap();
        assert_eq!(json["env"]["OWN"], "x");
    }

    #[test]
    fn test_render_daemon_templates_run_array() {
        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: crate::pitchfork_toml::RunCommand::Argv(vec![
                "redis-cli".into(),
                "-p".into(),
                "{{ daemons.redis.port }}".into(),
                "a b".into(),
            ]),
            ..Default::default()
        };
        render_daemon_templates(&mut config, &mut ctx, None).unwrap();
        // Each argument is rendered on its own and stays one argument.
        assert_eq!(
            config.run,
            crate::pitchfork_toml::RunCommand::Argv(vec![
                "redis-cli".into(),
                "-p".into(),
                "6379".into(),
                "a b".into(),
            ])
        );
    }

    #[test]
    fn test_render_daemon_templates_env() {
        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            env: Some(IndexMap::from([
                (
                    "DATABASE_URL".to_string(),
                    "redis://localhost:{{ daemons.redis.port }}/0".to_string(),
                ),
                ("STATIC_VAR".to_string(), "unchanged".to_string()),
            ])),
            ..Default::default()
        };
        render_daemon_templates(&mut config, &mut ctx, None).unwrap();
        let env = config.env.unwrap();
        assert_eq!(env["DATABASE_URL"], "redis://localhost:6379/0");
        assert_eq!(env["STATIC_VAR"], "unchanged");
    }

    #[test]
    fn test_top_level_env_merged_as_defaults() {
        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let top_env = IndexMap::from([
            ("GRAM_HOST".to_string(), "localhost".to_string()),
            (
                "GRAM_URL".to_string(),
                "redis://{{ daemons.redis.port }}".to_string(),
            ),
        ]);
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            env: Some(IndexMap::from([(
                "GRAM_HOST".to_string(),
                "0.0.0.0".to_string(),
            )])),
            ..Default::default()
        };
        render_daemon_templates(&mut config, &mut ctx, Some(&top_env)).unwrap();
        let env = config.env.unwrap();
        // per-daemon wins
        assert_eq!(env["GRAM_HOST"], "0.0.0.0");
        // top-level default with template rendered
        assert_eq!(env["GRAM_URL"], "redis://6379");
    }

    #[test]
    fn test_env_exposed_in_context_for_other_fields() {
        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let top_env = IndexMap::from([("GRAM_HOST".to_string(), "localhost".to_string())]);
        let mut config = PitchforkTomlDaemon {
            run: "echo {{ env.GRAM_HOST }}".into(),
            ..Default::default()
        };
        render_daemon_templates(&mut config, &mut ctx, Some(&top_env)).unwrap();
        assert_eq!(config.run, "echo localhost");
    }

    #[test]
    fn test_env_values_cannot_self_reference() {
        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let top_env = IndexMap::from([
            ("A".to_string(), "value-a".to_string()),
            // env is not available while env values are rendered
            ("B".to_string(), "{{ env.A }}".to_string()),
        ]);
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            ..Default::default()
        };
        // Rendering env.B references {{ env.A }} which is undefined during
        // env-value rendering -> error propagates.
        assert!(render_daemon_templates(&mut config, &mut ctx, Some(&top_env)).is_err());
    }

    #[test]
    fn test_render_daemon_templates_on_output_run() {
        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            hooks: Some(crate::config_types::PitchforkTomlHooks {
                on_ready: None,
                on_fail: None,
                on_retry: None,
                on_stop: None,
                on_exit: None,
                on_output: Some(crate::config_types::OnOutputHook {
                    run: "curl http://localhost:{{ daemons.redis.port }}".into(),
                    filter: Some("ready".to_string()),
                    regex: None,
                    debounce: None,
                }),
            }),
            ..Default::default()
        };

        render_daemon_templates(&mut config, &mut ctx, None).unwrap();

        let hooks = config.hooks.unwrap();
        let on_output = hooks.on_output.unwrap();
        assert_eq!(on_output.run, "curl http://localhost:6379");
        assert_eq!(on_output.filter.as_deref(), Some("ready"));
    }

    #[test]
    fn test_render_daemon_templates_ready_cmd_array_per_argument() {
        use crate::config_types::ReadyCmd;
        use crate::pitchfork_toml::RunCommand;

        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            ready_cmd: Some(ReadyCmd::new(vec![
                "redis-cli".to_string(),
                "-p".to_string(),
                "{{ daemons.redis.port }}".to_string(),
                "ping {{ daemons.redis.port }}".to_string(),
            ])),
            ..Default::default()
        };

        render_daemon_templates(&mut config, &mut ctx, None).unwrap();

        // Each argument is rendered on its own, and a rendered value with a
        // space stays one argument.
        assert_eq!(
            config.ready_cmd.unwrap().run,
            RunCommand::Argv(vec![
                "redis-cli".to_string(),
                "-p".to_string(),
                "6379".to_string(),
                "ping 6379".to_string(),
            ])
        );
    }

    #[test]
    fn test_render_daemon_templates_health_cmd_array_per_argument() {
        use crate::config_types::HealthCmd;
        use crate::pitchfork_toml::RunCommand;

        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            health_cmd: Some(HealthCmd {
                run: RunCommand::Argv(vec![
                    "redis-cli".to_string(),
                    "-p".to_string(),
                    "{{ daemons.redis.port }}".to_string(),
                    "ping {{ daemons.redis.port }}".to_string(),
                ]),
                interval: Some(std::time::Duration::from_secs(5)),
                ..HealthCmd::default()
            }),
            ..Default::default()
        };

        render_daemon_templates(&mut config, &mut ctx, None).unwrap();

        let health_cmd = config.health_cmd.unwrap();
        assert_eq!(
            health_cmd.run,
            RunCommand::Argv(vec![
                "redis-cli".to_string(),
                "-p".to_string(),
                "6379".to_string(),
                "ping 6379".to_string(),
            ])
        );
        assert_eq!(health_cmd.interval, Some(std::time::Duration::from_secs(5)));
    }

    #[test]
    fn test_render_daemon_templates_ready_fields() {
        use crate::config_types::{ReadyCmd, ReadyHttp, ReadyOutput, ReadyPort};

        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            ready_cmd: Some(ReadyCmd::new("redis-cli -p {{ daemons.redis.port }} ping")),
            ready_output: Some(ReadyOutput::new("listening on {{ daemons.redis.port }}")),
            ready_http: Some(ReadyHttp {
                url: "http://localhost:{{ daemons.redis.port }}/health".to_string(),
                status: vec![200, 401],
                timeout: None,
            }),
            ready_port: Some(ReadyPort::from_template("{{ daemons.redis.port }}")),
            ..Default::default()
        };

        render_daemon_templates(&mut config, &mut ctx, None).unwrap();

        assert_eq!(
            config.ready_cmd.as_ref().unwrap().run,
            "redis-cli -p 6379 ping"
        );
        assert_eq!(
            config.ready_output.as_ref().unwrap().pattern,
            "listening on 6379"
        );
        let http = config.ready_http.unwrap();
        assert_eq!(http.url, "http://localhost:6379/health");
        assert_eq!(http.status, vec![200, 401]);
        assert_eq!(config.ready_port, Some(ReadyPort::new(6379)));
    }

    #[test]
    fn test_render_daemon_templates_health_fields() {
        use crate::config_types::{HealthCmd, HealthHttp};
        use std::time::Duration;

        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            health_cmd: Some(HealthCmd {
                run: "redis-cli -p {{ daemons.redis.port }} ping".into(),
                interval: Some(Duration::from_secs(10)),
                timeout: None,
                retries: Some(3),
            }),
            health_http: Some(HealthHttp {
                url: "http://localhost:{{ daemons.redis.port }}/health".to_string(),
                status: vec![200],
                interval: None,
                timeout: Some(Duration::from_secs(5)),
                retries: None,
            }),
            ..Default::default()
        };

        render_daemon_templates(&mut config, &mut ctx, None).unwrap();

        let hc = config.health_cmd.unwrap();
        assert_eq!(hc.run, "redis-cli -p 6379 ping");
        assert_eq!(hc.interval, Some(Duration::from_secs(10)));
        assert_eq!(hc.retries, Some(3));
        let hh = config.health_http.unwrap();
        assert_eq!(hh.url, "http://localhost:6379/health");
        assert_eq!(hh.status, vec![200]);
        assert_eq!(hh.timeout, Some(Duration::from_secs(5)));
    }

    #[test]
    fn test_render_daemon_templates_ready_port_invalid() {
        use crate::config_types::ReadyPort;

        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            ready_port: Some(ReadyPort::from_template("{{ name }}")),
            ..Default::default()
        };

        let err = render_daemon_templates(&mut config, &mut ctx, None).unwrap_err();
        assert!(matches!(err, RenderError::InvalidPort { .. }));
    }

    #[test]
    fn test_render_daemon_templates_ready_port_literal_untouched() {
        use crate::config_types::ReadyPort;

        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            ready_port: Some(ReadyPort::new(8080)),
            ..Default::default()
        };

        render_daemon_templates(&mut config, &mut ctx, None).unwrap();
        assert_eq!(config.ready_port, Some(ReadyPort::new(8080)));
    }

    #[test]
    fn test_render_daemon_templates_health_port() {
        use crate::config_types::HealthPort;
        use std::time::Duration;

        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            health_port: Some(HealthPort {
                port: None,
                template: Some("{{ daemons.redis.port }}".to_string()),
                interval: Some(Duration::from_secs(10)),
                retries: Some(3),
                timeout: Some(Duration::from_secs(5)),
            }),
            ..Default::default()
        };

        render_daemon_templates(&mut config, &mut ctx, None).unwrap();
        let hp = config.health_port.unwrap();
        assert_eq!(hp.port, Some(6379));
        assert!(hp.template.is_none());
        assert_eq!(hp.interval, Some(Duration::from_secs(10)));
        assert_eq!(hp.retries, Some(3));
        assert_eq!(hp.timeout, Some(Duration::from_secs(5)));
    }

    #[test]
    fn test_render_daemon_templates_health_port_invalid() {
        use crate::config_types::HealthPort;

        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            health_port: Some(HealthPort::from_template("{{ name }}")),
            ..Default::default()
        };

        let err = render_daemon_templates(&mut config, &mut ctx, None).unwrap_err();
        assert!(matches!(err, RenderError::InvalidPort { .. }));
    }

    #[test]
    fn test_render_daemon_templates_health_port_literal_untouched() {
        use crate::config_types::HealthPort;

        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            health_port: Some(HealthPort::new(8080)),
            ..Default::default()
        };

        render_daemon_templates(&mut config, &mut ctx, None).unwrap();
        assert_eq!(config.health_port, Some(HealthPort::new(8080)));
    }

    #[test]
    fn test_render_daemon_templates_hook_error_does_not_fail() {
        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "echo".into(),
            hooks: Some(crate::config_types::PitchforkTomlHooks {
                on_ready: Some("{{ nonexistent }}".to_string()),
                on_fail: None,
                on_retry: None,
                on_stop: None,
                on_exit: None,
                on_output: None,
            }),
            ..Default::default()
        };

        // Hook template errors are silently converted to None — daemon still starts
        render_daemon_templates(&mut config, &mut ctx, None).unwrap();
        let hooks = config.hooks.unwrap();
        assert!(hooks.on_ready.is_none());
    }

    #[test]
    fn test_render_daemon_templates_run_error_still_fails() {
        let mut ctx = make_context_with_daemon("redis", vec![6379]);
        let mut config = PitchforkTomlDaemon {
            run: "{{ nonexistent }}".into(),
            ..Default::default()
        };

        // Non-hook template errors still propagate as Err
        assert!(render_daemon_templates(&mut config, &mut ctx, None).is_err());
    }

    #[test]
    fn env_file_layers_under_inline_env_and_skips_missing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".env"), "A=file\nB=file\n").unwrap();
        std::fs::write(
            dir.path().join(".env.local"),
            "B=local\nexport C=\"${B}-x\"\n",
        )
        .unwrap();
        let config = PitchforkTomlDaemon {
            run: "echo".into(),
            env_file: vec![".env".into(), ".env.local".into(), "missing".into()],
            env: Some(IndexMap::from([("A".to_string(), "inline".to_string())])),
            path: Some(dir.path().join("pitchfork.toml")),
            ..Default::default()
        };
        let env = daemon_env_with_files(&config).unwrap().unwrap();
        assert_eq!(env["A"], "inline");
        assert_eq!(env["B"], "local");
        assert_eq!(env["C"], "local-x");
    }

    #[test]
    fn env_file_later_files_interpolate_earlier_ones() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.env"), "HOST=db\n").unwrap();
        std::fs::write(dir.path().join("b.env"), "URL=pg://${HOST}/x\n").unwrap();
        let config = PitchforkTomlDaemon {
            run: "echo".into(),
            env_file: vec!["a.env".into(), "b.env".into()],
            path: Some(dir.path().join("pitchfork.toml")),
            ..Default::default()
        };
        let env = daemon_env_with_files(&config).unwrap().unwrap();
        assert_eq!(env["URL"], "pg://db/x");
    }

    #[test]
    fn env_file_substitution_prefers_inline_env() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.env"), "HOST=file\n").unwrap();
        std::fs::write(dir.path().join("b.env"), "URL=pg://${HOST}\n").unwrap();
        let config = PitchforkTomlDaemon {
            run: "echo".into(),
            env_file: vec!["a.env".into(), "b.env".into()],
            env: Some(IndexMap::from([("HOST".to_string(), "inline".to_string())])),
            path: Some(dir.path().join("pitchfork.toml")),
            ..Default::default()
        };
        let env = daemon_env_with_files(&config).unwrap().unwrap();
        assert_eq!(env["URL"], "pg://inline");
    }

    #[test]
    fn env_file_syntax_error_names_the_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".env"), "not valid = = =\n").unwrap();
        let config = PitchforkTomlDaemon {
            run: "echo".into(),
            env_file: vec![".env".into()],
            path: Some(dir.path().join("pitchfork.toml")),
            ..Default::default()
        };
        let err = daemon_env_with_files(&config).unwrap_err().to_string();
        assert!(err.contains(".env"), "{err}");
    }
}
