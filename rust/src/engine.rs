use crate::error::{single_line, unsafe_display_char, Category, Failure, Reason, Result};
use crate::faults;
use crate::format::{self, Doc};
use crate::paths::{self, Context};
use crate::spec::{
    AutoMode, Catalog, CliPolicy, CommandShape, ConfigFormat, EntryPolicy, HostSpec, SourceSpec,
};
use serde_json::{Map, Value};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub name: String,
    pub executable: String,
    pub args: Vec<String>,
}

impl Server {
    pub fn new(name: impl Into<String>, executable: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            executable: executable.into(),
            args: Vec::new(),
        }
    }

    pub fn with_args(mut self, args: Vec<String>) -> Self {
        self.args = args;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostSelector {
    Auto,
    Explicit(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostState {
    Configured,
    Missing,
    Indeterminate,
}

impl HostState {
    pub fn as_str(self) -> &'static str {
        match self {
            HostState::Configured => "configured",
            HostState::Missing => "missing",
            HostState::Indeterminate => "indeterminate",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDetection {
    pub host: String,
    pub display_name: String,
    pub state: HostState,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DetectOptions {
    pub server_name: String,
    pub hosts: HostSelector,
}

impl DetectOptions {
    pub fn new(server_name: impl Into<String>, hosts: HostSelector) -> Self {
        Self {
            server_name: server_name.into(),
            hosts,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptPolicy {
    Never,
    TerminalDefaultNo,
}

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub server: Server,
    pub hosts: HostSelector,
    pub dry_run: bool,
    pub prompt: PromptPolicy,
    pub(crate) assume_tty: bool,
}

impl InstallOptions {
    pub fn new(server: Server, hosts: HostSelector) -> Self {
        Self {
            server,
            hosts,
            dry_run: false,
            prompt: PromptPolicy::Never,
            assume_tty: false,
        }
    }

    pub fn with_dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }

    pub fn with_prompt(mut self, prompt: PromptPolicy) -> Self {
        self.prompt = prompt;
        self
    }

    pub(crate) fn with_assume_tty(mut self, assume_tty: bool) -> Self {
        self.assume_tty = assume_tty;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Installed,
    Uninstalled,
    Unchanged,
    Canceled,
    Error,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Installed => "installed",
            Outcome::Uninstalled => "uninstalled",
            Outcome::Unchanged => "unchanged",
            Outcome::Canceled => "canceled",
            Outcome::Error => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostOutcome {
    pub host: String,
    pub outcome: Outcome,
    pub changed: bool,
    pub error: Option<Category>,
    pub message: Option<String>,
    pub command: Option<Vec<String>>,
    pub path: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OperationReport {
    pub ok: bool,
    pub canceled: bool,
    pub results: Vec<HostOutcome>,
    pub messages: Vec<String>,
}

pub trait PromptIo {
    fn write(&mut self, text: &str);
    fn read_line(&mut self) -> std::io::Result<String>;
}

pub struct StdPromptIo;

impl PromptIo for StdPromptIo {
    fn write(&mut self, text: &str) {
        let mut stdout = std::io::stdout();
        let _ = stdout.write_all(text.as_bytes());
        let _ = stdout.flush();
    }

    fn read_line(&mut self) -> std::io::Result<String> {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        Ok(line)
    }
}

pub struct CapturePromptIo {
    pub input: String,
    pub output: Vec<String>,
}

impl PromptIo for CapturePromptIo {
    fn write(&mut self, text: &str) {
        self.output.push(text.to_string());
    }

    fn read_line(&mut self) -> std::io::Result<String> {
        Ok(self.input.clone())
    }
}

pub fn host_present(host: &HostSpec, ctx: &Context) -> bool {
    if host.binaries.iter().any(|name| ctx.which(name).is_some()) {
        return true;
    }
    if let Some(auto) = &host.auto_discovery {
        if auto.mode == AutoMode::BinaryOrAbsoluteEnvDir {
            let name = auto.env.as_deref().unwrap_or_default();
            return paths::resolve_env_dir(name, host, ctx).is_some_and(|path| path.is_dir());
        }
    }
    host.desktop_paths.iter().any(|template| {
        paths::resolve_desktop(template, host, ctx)
            .map(|path| path.exists())
            .unwrap_or(false)
    })
}

pub(crate) fn is_auto_selector(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "*" | "auto" | "all"
    )
}

fn host_has_action_target(host: &HostSpec, ctx: &Context) -> bool {
    selected_cli(host, ctx).is_some() || host.writable_source_index().is_some()
}

fn select_hosts(catalog: &Catalog, ctx: &Context, selector: &HostSelector) -> Result<Vec<usize>> {
    match selector {
        HostSelector::Auto => Ok((0..catalog.hosts.len())
            .filter(|&index| host_present(&catalog.hosts[index], ctx))
            .collect()),
        HostSelector::Explicit(names) => {
            if names.is_empty() || names.iter().any(|name| is_auto_selector(name)) {
                return Ok((0..catalog.hosts.len())
                    .filter(|&index| host_present(&catalog.hosts[index], ctx))
                    .collect());
            }
            catalog.resolve_selection(names)
        }
    }
}

fn select_action_hosts(
    catalog: &Catalog,
    ctx: &Context,
    selector: &HostSelector,
) -> Result<Vec<usize>> {
    match selector {
        HostSelector::Auto => Ok((0..catalog.hosts.len())
            .filter(|&index| {
                let host = &catalog.hosts[index];
                host_present(host, ctx) && host_has_action_target(host, ctx)
            })
            .collect()),
        HostSelector::Explicit(names) => {
            if names.is_empty() || names.iter().any(|name| is_auto_selector(name)) {
                return Ok((0..catalog.hosts.len())
                    .filter(|&index| {
                        let host = &catalog.hosts[index];
                        host_present(host, ctx) && host_has_action_target(host, ctx)
                    })
                    .collect());
            }
            catalog.resolve_selection(names)
        }
    }
}

fn reason_from_failure(failure: &Failure) -> Reason {
    match failure.category {
        Category::InvalidEnv => Reason::InvalidEnv,
        Category::NotLossless => Reason::NotLossless,
        Category::IoError => Reason::Unreadable,
        _ => Reason::InvalidConfig,
    }
}

fn detect_one(host: &HostSpec, ctx: &Context, server_name: &str) -> HostDetection {
    let result = |state: HostState, reason: Option<Reason>| HostDetection {
        host: host.id.clone(),
        display_name: host.display_name.clone(),
        state,
        reason: reason.map(|r| r.as_str().to_string()),
    };
    if paths::first_barrier_env(host, ctx).is_some() {
        return result(HostState::Indeterminate, Some(Reason::NotLossless));
    }
    for source in &host.sources {
        if let SourceSpec::Barrier { path } = source {
            match paths::resolve_template(path, host, ctx) {
                Err(failure) => {
                    return result(
                        HostState::Indeterminate,
                        Some(reason_from_failure(&failure)),
                    )
                }
                Ok(resolved) => {
                    if resolved.exists() {
                        return result(HostState::Indeterminate, Some(Reason::NotLossless));
                    }
                }
            }
        }
    }
    let mut indeterminate: Option<Reason> = None;
    let mut configured = false;
    for source in &host.sources {
        let SourceSpec::Config {
            path,
            format,
            container,
            nested_container,
            writable,
            when_env_set,
            when_env_unset,
            ..
        } = source
        else {
            continue;
        };
        if !paths::source_gate(when_env_set, when_env_unset, ctx) {
            continue;
        }
        let resolved = match paths::resolve_template(path, host, ctx) {
            Ok(resolved) => resolved,
            Err(failure) => {
                if indeterminate.is_none() {
                    indeterminate = Some(reason_from_failure(&failure));
                }
                continue;
            }
        };
        match format::read_doc(&resolved, *format, *writable) {
            Doc::Missing => {}
            Doc::Indeterminate(reason) => {
                if indeterminate.is_none() {
                    indeterminate = Some(reason);
                }
            }
            Doc::Value(root) => {
                match format::locate_container(&root, container, nested_container.as_deref()) {
                    Ok(Some(map)) => {
                        if map.contains_key(server_name) {
                            configured = true;
                        }
                    }
                    Ok(None) => {}
                    Err(reason) => {
                        if indeterminate.is_none() {
                            indeterminate = Some(reason);
                        }
                    }
                }
            }
        }
    }
    if let Some(reason) = indeterminate {
        return result(HostState::Indeterminate, Some(reason));
    }
    if configured {
        result(HostState::Configured, None)
    } else {
        result(HostState::Missing, None)
    }
}

pub fn detect_hosts(
    catalog: &Catalog,
    ctx: &Context,
    options: &DetectOptions,
) -> Result<Vec<HostDetection>> {
    validate_server_name(&options.server_name)?;
    let hosts = select_hosts(catalog, ctx, &options.hosts)?;
    Ok(hosts
        .iter()
        .map(|&index| detect_one(&catalog.hosts[index], ctx, &options.server_name))
        .collect())
}

pub fn install_server(
    catalog: &Catalog,
    ctx: &Context,
    options: &InstallOptions,
) -> Result<OperationReport> {
    install_server_with_prompt_io(catalog, ctx, options, &mut StdPromptIo)
}

pub fn install_server_with_prompt_io(
    catalog: &Catalog,
    ctx: &Context,
    options: &InstallOptions,
    io: &mut dyn PromptIo,
) -> Result<OperationReport> {
    validate_server(&options.server)?;
    let hosts = select_action_hosts(catalog, ctx, &options.hosts)?;
    let mut messages: Vec<String> = Vec::new();
    let prompting = options.prompt == PromptPolicy::TerminalDefaultNo
        && !options.dry_run
        && !hosts.is_empty()
        && (options.assume_tty
            || (std::io::stdin().is_terminal() && std::io::stdout().is_terminal()));
    if prompting {
        let mut lines = vec!["MCP hosts to update:".to_string()];
        for &index in &hosts {
            let host = &catalog.hosts[index];
            lines.push(format!(
                "  - {} ({})",
                host.id,
                single_line(&planned_target(ctx, host, &options.server))
            ));
        }
        let question = if hosts.len() == 1 {
            format!(
                "Install MCP server '{}' for {}? [y/N]",
                options.server.name, catalog.hosts[hosts[0]].id
            )
        } else {
            format!(
                "Install MCP server '{}' for {} host(s)? [y/N]",
                options.server.name,
                hosts.len()
            )
        };
        lines.push(question);
        for line in &lines {
            io.write(&format!("{line}\n"));
        }
        messages.extend(lines);
        let answer = io.read_line().unwrap_or_default();
        let accepted = matches!(answer.trim().to_lowercase().as_str(), "y" | "yes");
        if !accepted {
            messages.push("Canceled.".to_string());
            io.write("Canceled.\n");
            let results = hosts
                .iter()
                .map(|&index| HostOutcome {
                    host: catalog.hosts[index].id.clone(),
                    outcome: Outcome::Canceled,
                    changed: false,
                    error: None,
                    message: None,
                    command: None,
                    path: None,
                })
                .collect();
            return Ok(sanitize_report(OperationReport {
                ok: true,
                canceled: true,
                results,
                messages,
            }));
        }
    }
    let mut results = Vec::new();
    for &index in &hosts {
        let host = &catalog.hosts[index];
        match install_one(catalog, ctx, host, &options.server, options.dry_run) {
            Ok((outcome, message)) => {
                messages.push(message);
                results.push(outcome);
            }
            Err(failure) => {
                messages.push(format!("error {}: {}", host.id, failure.category));
                results.push(error_outcome(host, &failure));
            }
        }
    }
    let ok = results
        .iter()
        .all(|outcome| outcome.outcome != Outcome::Error);
    Ok(sanitize_report(OperationReport {
        ok,
        canceled: false,
        results,
        messages,
    }))
}

pub fn uninstall_server(
    catalog: &Catalog,
    ctx: &Context,
    options: &InstallOptions,
) -> Result<OperationReport> {
    validate_server_name(&options.server.name)?;
    let hosts = select_action_hosts(catalog, ctx, &options.hosts)?;
    let mut messages = Vec::new();
    let mut results = Vec::new();
    for &index in &hosts {
        let host = &catalog.hosts[index];
        match uninstall_one(catalog, ctx, host, &options.server, options.dry_run) {
            Ok((outcome, message)) => {
                messages.push(message);
                results.push(outcome);
            }
            Err(failure) => {
                messages.push(format!("error {}: {}", host.id, failure.category));
                results.push(error_outcome(host, &failure));
            }
        }
    }
    let ok = results
        .iter()
        .all(|outcome| outcome.outcome != Outcome::Error);
    Ok(sanitize_report(OperationReport {
        ok,
        canceled: false,
        results,
        messages,
    }))
}

fn sanitize_report(mut report: OperationReport) -> OperationReport {
    for message in &mut report.messages {
        *message = single_line(message);
    }
    for result in &mut report.results {
        if let Some(message) = &mut result.message {
            *message = single_line(message);
        }
    }
    report
}

fn validate_server_name(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(Failure::new(
            Category::InvalidRequest,
            "server name must not be empty",
        ));
    }
    if name.starts_with('-') {
        return Err(Failure::new(
            Category::InvalidRequest,
            "server name must not start with '-'",
        ));
    }
    if name.chars().any(unsafe_display_char) {
        return Err(Failure::new(
            Category::InvalidRequest,
            "server name must not contain control or formatting characters",
        ));
    }
    Ok(())
}

fn validate_server(server: &Server) -> Result<()> {
    validate_server_name(&server.name)?;
    if server.executable.trim().is_empty() {
        return Err(Failure::new(
            Category::InvalidRequest,
            "server executable must not be empty",
        ));
    }
    Ok(())
}

fn error_outcome(host: &HostSpec, failure: &Failure) -> HostOutcome {
    HostOutcome {
        host: host.id.clone(),
        outcome: Outcome::Error,
        changed: false,
        error: Some(failure.category),
        message: Some(failure.message.clone()),
        command: None,
        path: None,
    }
}

fn selected_cli(host: &HostSpec, ctx: &Context) -> Option<(String, PathBuf)> {
    host.cli.as_ref()?;
    host.binaries
        .iter()
        .find_map(|name| ctx.which(name).map(|path| (name.clone(), path)))
}

fn install_one(
    catalog: &Catalog,
    ctx: &Context,
    host: &HostSpec,
    server: &Server,
    dry_run: bool,
) -> Result<(HostOutcome, String)> {
    if let Some((name, path)) = selected_cli(host, ctx) {
        let cli = host.cli.as_ref().expect("selected_cli requires cli policy");
        return install_cli(catalog, ctx, host, cli, &name, &path, server, dry_run);
    }
    if host.writable_source_index().is_some() {
        return install_config(catalog, ctx, host, server, dry_run);
    }
    if host.cli.is_some() {
        return Err(Failure::new(
            Category::ExecutableNotFound,
            format!("{}: no executable found on PATH", host.id),
        ));
    }
    Err(Failure::new(
        Category::InvalidConfig,
        format!("{}: no install target", host.id),
    ))
}

fn uninstall_one(
    catalog: &Catalog,
    ctx: &Context,
    host: &HostSpec,
    server: &Server,
    dry_run: bool,
) -> Result<(HostOutcome, String)> {
    if let Some((name, path)) = selected_cli(host, ctx) {
        let cli = host.cli.as_ref().expect("selected_cli requires cli policy");
        return uninstall_cli(catalog, ctx, host, cli, &name, &path, server, dry_run);
    }
    if host.writable_source_index().is_some() {
        return uninstall_config(catalog, ctx, host, server, dry_run);
    }
    if host.cli.is_some() {
        return Err(Failure::new(
            Category::ExecutableNotFound,
            format!("{}: no executable found on PATH", host.id),
        ));
    }
    Err(Failure::new(
        Category::InvalidConfig,
        format!("{}: no uninstall target", host.id),
    ))
}

struct WritableConfig<'a> {
    path: &'a str,
    format: ConfigFormat,
    container: &'a [String],
    nested: Option<&'a [String]>,
    entry: &'a EntryPolicy,
}

fn writable_config(host: &HostSpec) -> Result<WritableConfig<'_>> {
    let index = host.writable_source_index().ok_or_else(|| {
        Failure::new(
            Category::InvalidConfig,
            format!("{}: no writable configuration", host.id),
        )
    })?;
    match &host.sources[index] {
        SourceSpec::Config {
            path,
            format,
            container,
            nested_container,
            entry,
            ..
        } => {
            let entry = entry.as_ref().ok_or_else(|| {
                Failure::new(
                    Category::InvalidConfig,
                    format!("{}: writable source has no entry policy", host.id),
                )
            })?;
            Ok(WritableConfig {
                path,
                format: *format,
                container,
                nested: nested_container.as_deref(),
                entry,
            })
        }
        SourceSpec::Barrier { .. } => Err(Failure::new(
            Category::InvalidConfig,
            format!("{}: writable source is a barrier", host.id),
        )),
    }
}

fn check_barriers(host: &HostSpec, ctx: &Context) -> Result<()> {
    if let Some(name) = paths::first_barrier_env(host, ctx) {
        return Err(Failure::new(
            Category::NotLossless,
            format!("{}: {name} selects layered configuration", host.id),
        ));
    }
    for source in &host.sources {
        if let SourceSpec::Barrier { path } = source {
            let resolved = paths::resolve_template(path, host, ctx)?;
            if resolved.exists() {
                return Err(Failure::new(
                    Category::NotLossless,
                    format!(
                        "{}: layered configuration at {} cannot be updated losslessly",
                        host.id,
                        resolved.display()
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn ensure_container_mut<'a>(
    root: &'a mut Map<String, Value>,
    path: &[String],
    host: &HostSpec,
) -> Result<&'a mut Map<String, Value>> {
    if path.is_empty() {
        return Ok(root);
    }
    let key = path[0].clone();
    let value = root.entry(key).or_insert_with(|| Value::Object(Map::new()));
    match value {
        Value::Object(map) => ensure_container_mut(map, &path[1..], host),
        _ => Err(Failure::new(
            Category::InvalidConfig,
            format!("{}: container path is not an object", host.id),
        )),
    }
}

fn apply_entry_policy(
    entry: &mut Map<String, Value>,
    policy: &EntryPolicy,
    server: &Server,
    host: &HostSpec,
) -> Result<()> {
    if let Some(field) = &policy.type_field {
        let value = policy.type_value.as_ref().ok_or_else(|| {
            Failure::new(
                Category::InvalidConfig,
                format!("{}: entry policy has no typeValue", host.id),
            )
        })?;
        entry.insert(field.clone(), Value::String(value.clone()));
    }
    match policy.command {
        CommandShape::String => {
            entry.insert(
                "command".to_string(),
                Value::String(server.executable.clone()),
            );
            let args = server.args.iter().cloned().map(Value::String).collect();
            entry.insert("args".to_string(), Value::Array(args));
        }
        CommandShape::Array => {
            let mut command = Vec::with_capacity(server.args.len() + 1);
            command.push(Value::String(server.executable.clone()));
            command.extend(server.args.iter().cloned().map(Value::String));
            entry.insert("command".to_string(), Value::Array(command));
        }
    }
    for (key, value) in &policy.defaults {
        entry.entry(key.clone()).or_insert_with(|| value.clone());
    }
    for (key, value) in &policy.overrides {
        entry.insert(key.clone(), value.clone());
    }
    Ok(())
}

fn render_json(root: &Map<String, Value>, host: &HostSpec) -> Result<String> {
    let mut text = serde_json::to_string_pretty(root).map_err(|error| {
        Failure::new(
            Category::InvalidConfig,
            format!("{}: render JSON: {error}", host.id),
        )
    })?;
    text.push('\n');
    Ok(text)
}

fn build_fresh_root(path: &[String], name: &str, entry: Value) -> Map<String, Value> {
    let mut leaf = Map::new();
    leaf.insert(name.to_string(), entry);
    let mut value = Value::Object(leaf);
    for key in path.iter().rev() {
        let mut parent = Map::new();
        parent.insert(key.clone(), value);
        value = Value::Object(parent);
    }
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn install_config(
    catalog: &Catalog,
    ctx: &Context,
    host: &HostSpec,
    server: &Server,
    dry_run: bool,
) -> Result<(HostOutcome, String)> {
    check_barriers(host, ctx)?;
    let config = writable_config(host)?;
    let path = paths::resolve_template(config.path, host, ctx)?;
    let mut root = match format::read_doc(&path, config.format, true) {
        Doc::Missing => Map::new(),
        Doc::Indeterminate(reason) => return Err(Failure::from_reason(reason, &host.id)),
        Doc::Value(map) => map,
    };
    let container_path = format::container_path(&root, config.container, config.nested)
        .map_err(|reason| Failure::from_reason(reason, &host.id))?;
    let existing = match format::locate_container(&root, config.container, config.nested) {
        Ok(Some(map)) => map.get(&server.name).cloned(),
        Ok(None) => None,
        Err(reason) => return Err(Failure::from_reason(reason, &host.id)),
    };
    let mut entry = match existing {
        Some(Value::Object(map)) => {
            if format::entry_is_non_stdio(
                &map,
                &catalog.policy.non_stdio_url_keys,
                &catalog.policy.stdio_transport,
                &host.accepted_types,
            ) && !faults::dropped("non-stdio")
            {
                return Err(Failure::new(
                    Category::NonStdioTransport,
                    format!(
                        "{}: server '{}' uses a non-stdio transport",
                        host.id, server.name
                    ),
                ));
            }
            if faults::dropped("key-preservation") {
                Map::new()
            } else {
                map
            }
        }
        Some(_) => {
            return Err(Failure::new(
                Category::InvalidConfig,
                format!("{}: server '{}' is not an object", host.id, server.name),
            ))
        }
        None => Map::new(),
    };
    apply_entry_policy(&mut entry, config.entry, server, host)?;
    if faults::dropped("key-preservation") {
        root = build_fresh_root(&container_path, &server.name, Value::Object(entry));
    } else {
        let container = ensure_container_mut(&mut root, &container_path, host)?;
        container.insert(server.name.clone(), Value::Object(entry));
    }
    let rendered = render_json(&root, host)?;
    if !dry_run {
        paths::atomic_write(&path, rendered.as_bytes()).map_err(|error| {
            Failure::new(
                Category::IoError,
                format!("{}: write {}: {error}", host.id, path.display()),
            )
        })?;
    }
    let display = ctx.display_path(&path);
    let message = if dry_run {
        format!("would install {} ({display})", host.id)
    } else {
        format!("installed {} ({display})", host.id)
    };
    Ok((
        HostOutcome {
            host: host.id.clone(),
            outcome: Outcome::Installed,
            changed: !dry_run,
            error: None,
            message: Some(message.clone()),
            command: None,
            path: Some(display),
        },
        message,
    ))
}

fn uninstall_config(
    _catalog: &Catalog,
    ctx: &Context,
    host: &HostSpec,
    server: &Server,
    dry_run: bool,
) -> Result<(HostOutcome, String)> {
    check_barriers(host, ctx)?;
    let config = writable_config(host)?;
    let path = paths::resolve_template(config.path, host, ctx)?;
    let display = ctx.display_path(&path);
    let mut root = match format::read_doc(&path, config.format, true) {
        Doc::Missing => {
            let message = format!("{} unchanged ({display})", host.id);
            return Ok((
                HostOutcome {
                    host: host.id.clone(),
                    outcome: Outcome::Unchanged,
                    changed: false,
                    error: None,
                    message: Some(message.clone()),
                    command: None,
                    path: Some(display),
                },
                message,
            ));
        }
        Doc::Indeterminate(reason) => return Err(Failure::from_reason(reason, &host.id)),
        Doc::Value(map) => map,
    };
    let container_path = format::container_path(&root, config.container, config.nested)
        .map_err(|reason| Failure::from_reason(reason, &host.id))?;
    let container = match format::locate_container(&root, config.container, config.nested) {
        Ok(Some(map)) => map,
        Ok(None) => {
            let message = format!("{} unchanged ({display})", host.id);
            return Ok((
                HostOutcome {
                    host: host.id.clone(),
                    outcome: Outcome::Unchanged,
                    changed: false,
                    error: None,
                    message: Some(message.clone()),
                    command: None,
                    path: Some(display),
                },
                message,
            ));
        }
        Err(reason) => return Err(Failure::from_reason(reason, &host.id)),
    };
    let Some(value) = container.get(&server.name) else {
        let message = format!("{} unchanged ({display})", host.id);
        return Ok((
            HostOutcome {
                host: host.id.clone(),
                outcome: Outcome::Unchanged,
                changed: false,
                error: None,
                message: Some(message.clone()),
                command: None,
                path: Some(display),
            },
            message,
        ));
    };
    match value {
        Value::Object(entry) => {
            if format::entry_is_non_stdio(
                entry,
                &_catalog.policy.non_stdio_url_keys,
                &_catalog.policy.stdio_transport,
                &host.accepted_types,
            ) && !faults::dropped("non-stdio")
            {
                return Err(Failure::new(
                    Category::NonStdioTransport,
                    format!(
                        "{}: server '{}' uses a non-stdio transport",
                        host.id, server.name
                    ),
                ));
            }
        }
        _ => {
            return Err(Failure::new(
                Category::InvalidConfig,
                format!("{}: server '{}' is not an object", host.id, server.name),
            ))
        }
    }
    if dry_run {
        let message = format!("would uninstall {} ({display})", host.id);
        return Ok((
            HostOutcome {
                host: host.id.clone(),
                outcome: Outcome::Uninstalled,
                changed: false,
                error: None,
                message: Some(message.clone()),
                command: None,
                path: Some(display),
            },
            message,
        ));
    }
    let target = ensure_container_mut(&mut root, &container_path, host)?;
    target.remove(&server.name);
    let rendered = render_json(&root, host)?;
    paths::atomic_write(&path, rendered.as_bytes()).map_err(|error| {
        Failure::new(
            Category::IoError,
            format!("{}: write {}: {error}", host.id, path.display()),
        )
    })?;
    let message = format!("uninstalled {} ({display})", host.id);
    Ok((
        HostOutcome {
            host: host.id.clone(),
            outcome: Outcome::Uninstalled,
            changed: true,
            error: None,
            message: Some(message.clone()),
            command: None,
            path: Some(display),
        },
        message,
    ))
}

fn preflight_cli(
    catalog: &Catalog,
    host: &HostSpec,
    ctx: &Context,
    server_name: &str,
) -> Result<()> {
    if let Some(name) = paths::first_barrier_env(host, ctx) {
        return Err(Failure::new(
            Category::NotLossless,
            format!("{}: {name} selects layered configuration", host.id),
        ));
    }
    for source in &host.sources {
        match source {
            SourceSpec::Barrier { path } => {
                let resolved = paths::resolve_template(path, host, ctx)?;
                if resolved.exists() {
                    return Err(Failure::new(
                        Category::NotLossless,
                        format!(
                            "{}: layered configuration at {} cannot be updated losslessly",
                            host.id,
                            resolved.display()
                        ),
                    ));
                }
            }
            SourceSpec::Config {
                path,
                format,
                container,
                nested_container,
                when_env_set,
                when_env_unset,
                ..
            } => {
                if !paths::source_gate(when_env_set, when_env_unset, ctx) {
                    continue;
                }
                let resolved = paths::resolve_template(path, host, ctx)?;
                match format::read_doc(&resolved, *format, false) {
                    Doc::Missing => {}
                    Doc::Indeterminate(reason) => {
                        return Err(Failure::from_reason(reason, &host.id))
                    }
                    Doc::Value(root) => {
                        let located =
                            format::locate_container(&root, container, nested_container.as_deref())
                                .map_err(|reason| Failure::from_reason(reason, &host.id))?;
                        if let Some(map) = located {
                            if let Some(value) = map.get(server_name) {
                                match value {
                                    Value::Object(entry) => {
                                        if format::entry_is_non_stdio(
                                            entry,
                                            &catalog.policy.non_stdio_url_keys,
                                            &catalog.policy.stdio_transport,
                                            &host.accepted_types,
                                        ) && !faults::dropped("non-stdio")
                                        {
                                            return Err(Failure::new(
                                                Category::NonStdioTransport,
                                                format!(
                                                    "{}: server '{}' uses a non-stdio transport",
                                                    host.id, server_name
                                                ),
                                            ));
                                        }
                                    }
                                    _ => {
                                        return Err(Failure::new(
                                            Category::InvalidConfig,
                                            format!(
                                                "{}: server '{}' is not an object",
                                                host.id, server_name
                                            ),
                                        ))
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

struct CliRun {
    status: ExitStatus,
    stdout: String,
    combined: String,
}

impl CliRun {
    fn success(&self) -> bool {
        self.status.success()
    }
}

fn format_exit_status(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exited with status {code}"),
        None => format!("terminated ({status})"),
    }
}

fn run_cli(
    ctx: &Context,
    program: &Path,
    argv: &[String],
    stdin_data: Option<&str>,
    host: &HostSpec,
) -> Result<CliRun> {
    let mut command = Command::new(program);
    command.args(&argv[1..]);
    command.env_clear().envs(&ctx.env).current_dir(&ctx.cwd);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    match stdin_data {
        Some(_) => {
            command.stdin(Stdio::piped());
        }
        None => {
            command.stdin(Stdio::null());
        }
    }
    let mut child = command.spawn().map_err(|error| {
        Failure::new(
            Category::CommandFailed,
            format!("{}: run {}: {error}", host.id, argv[0]),
        )
    })?;
    if let Some(data) = stdin_data {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(data.as_bytes());
        }
    }
    let output = child.wait_with_output().map_err(|error| {
        Failure::new(
            Category::CommandFailed,
            format!("{}: wait {}: {error}", host.id, argv[0]),
        )
    })?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut combined = stdout.clone();
    combined.push('\n');
    combined.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok(CliRun {
        status: output.status,
        stdout,
        combined,
    })
}

fn contains_any(haystack: &str, needles: &[String]) -> bool {
    let lowered = haystack.to_lowercase();
    needles
        .iter()
        .any(|needle| lowered.contains(&needle.to_lowercase()))
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn line_names_server(line: &str, name: &str) -> bool {
    let lowered = line.to_lowercase();
    let needle = name.to_lowercase();
    lowered
        .split(|ch: char| {
            !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '/' | '\\' | '.'))
        })
        .any(|token| token == needle)
}

fn matches_not_found(
    text: &str,
    cli: &CliPolicy,
    server_name: &str,
    policy: &crate::spec::Policy,
) -> bool {
    text.lines().any(|line| {
        let lowered = line.to_lowercase();
        if policy
            .not_found_exclusions
            .iter()
            .any(|excluded| lowered.contains(&excluded.to_lowercase()))
        {
            return false;
        }
        if !cli
            .not_found
            .iter()
            .any(|pattern| lowered.contains(&pattern.to_lowercase()))
        {
            return false;
        }
        line_names_server(line, server_name)
            || policy
                .not_found_without_name
                .iter()
                .any(|pattern| lowered.contains(&pattern.to_lowercase()))
    })
}

fn matches_exit_zero_not_found(
    stdout: &str,
    cli: &CliPolicy,
    server_name: &str,
    policy: &crate::spec::Policy,
) -> bool {
    let lines: Vec<&str> = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return false;
    }
    lines.iter().all(|line| {
        let lowered = line.to_lowercase();
        !policy
            .not_found_exclusions
            .iter()
            .any(|excluded| lowered.contains(&excluded.to_lowercase()))
            && cli
                .not_found
                .iter()
                .any(|pattern| lowered.contains(&pattern.to_lowercase()))
            && line_names_server(line, server_name)
    })
}

fn expand_template(template: &[String], server: &Server) -> Vec<String> {
    let mut out = Vec::new();
    for token in template {
        if token == "{args}" {
            out.extend(server.args.iter().cloned());
            continue;
        }
        let mut value = String::new();
        let mut rest = token.as_str();
        while let Some(position) = rest.find('{') {
            value.push_str(&rest[..position]);
            let after = &rest[position..];
            if let Some(tail) = after.strip_prefix("{name}") {
                value.push_str(&server.name);
                rest = tail;
            } else if let Some(tail) = after.strip_prefix("{command}") {
                value.push_str(&server.executable);
                rest = tail;
            } else if let Some(tail) = after.strip_prefix("{args}") {
                value.push_str(&server.args.join(" "));
                rest = tail;
            } else {
                value.push('{');
                rest = &after[1..];
            }
        }
        value.push_str(rest);
        out.push(value);
    }
    out
}

fn with_program(program: &str, rest: &[String]) -> Vec<String> {
    let mut argv = Vec::with_capacity(rest.len() + 1);
    argv.push(program.to_string());
    argv.extend(rest.iter().cloned());
    argv
}

fn check_add_success(
    run: &CliRun,
    cli: &CliPolicy,
    server: &Server,
    host: &HostSpec,
    binary_name: &str,
    stage: &str,
) -> Result<()> {
    if !run.success() {
        return Err(Failure::new(
            Category::CommandFailed,
            format!(
                "{}: {} {} {}",
                host.id,
                binary_name,
                stage,
                format_exit_status(run.status)
            ),
        ));
    }
    if !faults::dropped("hermes") {
        if let Some(required) = &cli.success_requires {
            let expected = required.replace("{name}", &server.name);
            if !contains_ignore_case(&run.combined, &expected) {
                return Err(Failure::new(
                    Category::HermesConfirmationMissing,
                    format!("{}: expected output containing '{expected}'", host.id),
                ));
            }
        }
    }
    Ok(())
}

fn attach_retry_remove_context(mut failure: Failure, remove_note: Option<&str>) -> Failure {
    let suffix = match remove_note {
        Some(note) => format!("after {note}"),
        None => "existing entry may have been removed".to_string(),
    };
    failure.message = format!("{} ({suffix})", failure.message);
    failure
}

#[allow(clippy::too_many_arguments)]
fn install_cli(
    catalog: &Catalog,
    ctx: &Context,
    host: &HostSpec,
    cli: &CliPolicy,
    binary_name: &str,
    binary_path: &Path,
    server: &Server,
    dry_run: bool,
) -> Result<(HostOutcome, String)> {
    preflight_cli(catalog, host, ctx, &server.name)?;
    let add_argv = with_program(binary_name, &expand_template(&cli.add, server));
    let remove_argv = with_program(binary_name, &expand_template(&cli.remove, server));
    if dry_run {
        let message = format!("would run: {}", display_command(&add_argv));
        return Ok((
            HostOutcome {
                host: host.id.clone(),
                outcome: Outcome::Installed,
                changed: false,
                error: None,
                message: Some(message.clone()),
                command: Some(add_argv),
                path: None,
            },
            message,
        ));
    }
    let first = run_cli(ctx, binary_path, &add_argv, cli.stdin.as_deref(), host)?;
    if first.success() && !contains_any(&first.combined, &cli.already_exists) {
        check_add_success(&first, cli, server, host, binary_name, "add")?;
    } else if contains_any(&first.combined, &cli.already_exists) {
        let remove_result = run_cli(ctx, binary_path, &remove_argv, None, host);
        let remove_note = match &remove_result {
            Ok(run) if run.success() => None,
            Ok(run) => Some(format!("remove {}", format_exit_status(run.status))),
            Err(_) => Some("remove failed to run".to_string()),
        };
        let retry = run_cli(ctx, binary_path, &add_argv, cli.stdin.as_deref(), host)
            .map_err(|failure| attach_retry_remove_context(failure, remove_note.as_deref()))?;
        if retry.success() && !contains_any(&retry.combined, &cli.already_exists) {
            check_add_success(&retry, cli, server, host, binary_name, "retry add")
                .map_err(|failure| attach_retry_remove_context(failure, remove_note.as_deref()))?;
        } else if contains_any(&retry.combined, &cli.already_exists) {
            let detail = match remove_note {
                Some(note) => format!(
                    "{}: server '{}' already exists ({note})",
                    host.id, server.name
                ),
                None => format!("{}: server '{}' already exists", host.id, server.name),
            };
            return Err(Failure::new(Category::AlreadyExists, detail));
        } else {
            return Err(attach_retry_remove_context(
                Failure::new(
                    Category::CommandFailed,
                    format!(
                        "{}: {} retry add {}",
                        host.id,
                        binary_name,
                        format_exit_status(retry.status)
                    ),
                ),
                remove_note.as_deref(),
            ));
        }
    } else {
        return Err(Failure::new(
            Category::CommandFailed,
            format!(
                "{}: {} add {}",
                host.id,
                binary_name,
                format_exit_status(first.status)
            ),
        ));
    }
    let message = format!("installed {} via cli", host.id);
    Ok((
        HostOutcome {
            host: host.id.clone(),
            outcome: Outcome::Installed,
            changed: true,
            error: None,
            message: Some(message.clone()),
            command: Some(add_argv),
            path: None,
        },
        message,
    ))
}

#[allow(clippy::too_many_arguments)]
fn uninstall_cli(
    catalog: &Catalog,
    ctx: &Context,
    host: &HostSpec,
    cli: &CliPolicy,
    binary_name: &str,
    binary_path: &Path,
    server: &Server,
    dry_run: bool,
) -> Result<(HostOutcome, String)> {
    preflight_cli(catalog, host, ctx, &server.name)?;
    let remove_argv = with_program(binary_name, &expand_template(&cli.remove, server));
    if dry_run {
        let message = format!("would run: {}", display_command(&remove_argv));
        return Ok((
            HostOutcome {
                host: host.id.clone(),
                outcome: Outcome::Uninstalled,
                changed: false,
                error: None,
                message: Some(message.clone()),
                command: Some(remove_argv),
                path: None,
            },
            message,
        ));
    }
    let run = run_cli(ctx, binary_path, &remove_argv, None, host)?;
    let (outcome, changed, message) = if run.success() {
        if matches_exit_zero_not_found(&run.stdout, cli, &server.name, &catalog.policy) {
            (Outcome::Unchanged, false, format!("{} unchanged", host.id))
        } else {
            (
                Outcome::Uninstalled,
                true,
                format!("uninstalled {} via cli", host.id),
            )
        }
    } else if matches_not_found(&run.combined, cli, &server.name, &catalog.policy) {
        (Outcome::Unchanged, false, format!("{} unchanged", host.id))
    } else {
        return Err(Failure::new(
            Category::CommandFailed,
            format!(
                "{}: {} remove {}",
                host.id,
                binary_name,
                format_exit_status(run.status)
            ),
        ));
    };
    Ok((
        HostOutcome {
            host: host.id.clone(),
            outcome,
            changed,
            error: None,
            message: Some(message.clone()),
            command: Some(remove_argv),
            path: None,
        },
        message,
    ))
}

pub fn quote_arg(arg: &str) -> String {
    if arg.is_empty()
        || arg
            .chars()
            .any(|c| c.is_whitespace() || c == '\'' || c == '"')
    {
        format!("'{}'", arg.replace('\'', "'\\''"))
    } else {
        arg.to_string()
    }
}

pub fn display_command(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| quote_arg(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

fn planned_target(ctx: &Context, host: &HostSpec, server: &Server) -> String {
    if let Some((name, _)) = selected_cli(host, ctx) {
        if let Some(cli) = &host.cli {
            let argv = with_program(&name, &expand_template(&cli.add, server));
            return display_command(&argv);
        }
    }
    if let Some(index) = host.writable_source_index() {
        if let SourceSpec::Config { path, .. } = &host.sources[index] {
            if let Ok(resolved) = paths::resolve_template(path, host, ctx) {
                return ctx.display_path(&resolved);
            }
            return path.clone();
        }
    }
    if let Some(cli) = &host.cli {
        let name = host
            .binaries
            .first()
            .cloned()
            .unwrap_or_else(|| host.id.clone());
        let argv = with_program(&name, &expand_template(&cli.add, server));
        return display_command(&argv);
    }
    host.id.clone()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::collections::{hash_map::RandomState, BTreeMap};
    use std::fs;
    use std::hash::BuildHasher;
    use std::os::unix::fs::PermissionsExt;

    fn test_ctx(name: &str) -> (PathBuf, Context) {
        let root = std::env::temp_dir().join(format!(
            "mcpup-engine-test-{name}-{}-{:016x}",
            std::process::id(),
            RandomState::new().hash_one(name)
        ));
        let home = root.join("home");
        let bin = root.join("bin");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&bin).unwrap();
        let mut env = BTreeMap::new();
        env.insert("HOME".to_string(), home.to_string_lossy().into_owned());
        env.insert("PATH".to_string(), bin.to_string_lossy().into_owned());
        let ctx = Context::with_environment(home, env, root.clone());
        (root, ctx)
    }

    fn write_script(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn auto_install_and_uninstall_skip_cli_only_hosts_without_binary_before_prompting() {
        let (root, ctx) = test_ctx("auto-skip");
        let catalog = Catalog::load().unwrap();
        fs::create_dir_all(ctx.home.join(".claude")).unwrap();
        fs::create_dir_all(ctx.home.join(".factory")).unwrap();
        fs::write(ctx.home.join(".factory/mcp.json"), "{}\n").unwrap();

        let server = Server::new("confer", "confer").with_args(vec!["mcp".into()]);
        let opts = InstallOptions::new(server.clone(), HostSelector::Explicit(vec!["*".into()]))
            .with_prompt(PromptPolicy::TerminalDefaultNo)
            .with_assume_tty(true);
        let mut io = CapturePromptIo {
            input: "n\n".into(),
            output: Vec::new(),
        };
        let report = install_server_with_prompt_io(&catalog, &ctx, &opts, &mut io).unwrap();
        assert!(report.canceled);
        assert_eq!(report.results.len(), 1);
        assert_eq!(report.results[0].host, "droid");
        assert!(io.output.iter().any(|line| line.contains("for droid?")));

        fs::remove_dir_all(ctx.home.join(".factory")).unwrap();
        let uninstall = uninstall_server(
            &catalog,
            &ctx,
            &InstallOptions::new(server, HostSelector::Auto),
        )
        .unwrap();
        assert!(uninstall.ok);
        assert!(uninstall.results.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cli_failure_diagnostics_include_status_and_retry_context_without_leaking_stderr() {
        let (root, ctx) = test_ctx("cli-diag");
        let catalog = Catalog::load().unwrap();
        let bin = root.join("bin");
        let claude = bin.join("claude");
        let marker = root.join("removed");
        write_script(&claude, "#!/bin/sh\necho 'SECRET_TOKEN_XYZ' >&2\nexit 7\n");

        let server = Server::new("confer", "confer").with_args(vec!["mcp".into()]);
        let report = install_server(
            &catalog,
            &ctx,
            &InstallOptions::new(
                server.clone(),
                HostSelector::Explicit(vec!["claude".into()]),
            ),
        )
        .unwrap();
        let msg = report.results[0].message.as_deref().unwrap();
        assert!(msg.contains("claude add exited with status 7"), "{msg}");
        assert!(!msg.contains("SECRET_TOKEN_XYZ"), "{msg}");

        write_script(
            &claude,
            &format!(
                "#!/bin/sh\nif [ \"$2\" = \"add\" ]; then\n  if [ -f '{}' ]; then echo 'SECRET_RETRY' >&2; exit 9; fi\n  echo 'already exists' >&2; exit 1\nfi\n: > '{}'\nexit 0\n",
                marker.display(),
                marker.display()
            ),
        );
        let retry = install_server(
            &catalog,
            &ctx,
            &InstallOptions::new(
                server.clone(),
                HostSelector::Explicit(vec!["claude".into()]),
            ),
        )
        .unwrap();
        let retry_msg = retry.results[0].message.as_deref().unwrap();
        assert!(
            retry_msg.contains("retry add exited with status 9"),
            "{retry_msg}"
        );
        assert!(retry_msg.contains("may have been removed"), "{retry_msg}");
        assert!(!retry_msg.contains("SECRET_RETRY"), "{retry_msg}");

        write_script(
            &claude,
            "#!/bin/sh\nif [ \"$2\" = \"add\" ]; then echo 'already exists' >&2; exit 1; fi\nexit 5\n",
        );
        let stuck = install_server(
            &catalog,
            &ctx,
            &InstallOptions::new(server, HostSelector::Explicit(vec!["claude".into()])),
        )
        .unwrap();
        assert_eq!(stuck.results[0].error, Some(Category::AlreadyExists));
        let stuck_msg = stuck.results[0].message.as_deref().unwrap();
        assert!(
            stuck_msg.contains("remove exited with status 5"),
            "{stuck_msg}"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
