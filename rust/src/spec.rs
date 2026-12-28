use crate::error::{Category, Failure, Result};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Policy {
    pub non_stdio_url_keys: Vec<String>,
    pub stdio_transport: String,
    #[serde(default)]
    pub not_found_exclusions: Vec<String>,
    #[serde(default)]
    pub not_found_without_name: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Catalog {
    pub schema_version: u32,
    pub policy: Policy,
    pub hosts: Vec<HostSpec>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmptyPolicy {
    Default,
    Reject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TildePolicy {
    Expand,
    Reject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RelativePolicy {
    Reject,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EnvPathPolicy {
    #[serde(default)]
    pub env: Option<String>,
    pub default: String,
    pub empty: EmptyPolicy,
    pub tilde: TildePolicy,
    pub relative: RelativePolicy,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EnvVarPolicy {
    #[serde(default)]
    pub barrier: bool,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub empty: Option<EmptyPolicy>,
    #[serde(default)]
    pub tilde: Option<TildePolicy>,
    #[serde(default)]
    pub relative: Option<RelativePolicy>,
    #[serde(default)]
    pub windows: Option<EnvPathPolicy>,
}

impl EnvVarPolicy {
    pub fn path_policy(&self) -> Option<EnvPathPolicy> {
        Some(EnvPathPolicy {
            env: None,
            default: self.default.clone()?,
            empty: self.empty?,
            tilde: self.tilde?,
            relative: self.relative?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommandShape {
    String,
    Array,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntryPolicy {
    pub type_field: Option<String>,
    pub type_value: Option<String>,
    pub command: CommandShape,
    #[serde(default)]
    pub defaults: Map<String, Value>,
    #[serde(default)]
    pub overrides: Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfigFormat {
    Json,
    Toml,
    Yaml,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
#[allow(clippy::large_enum_variant)]
pub enum SourceSpec {
    Config {
        path: String,
        format: ConfigFormat,
        container: Vec<String>,
        #[serde(default, rename = "nestedContainer")]
        nested_container: Option<Vec<String>>,
        writable: bool,
        #[serde(default, rename = "whenEnvSet")]
        when_env_set: Option<String>,
        #[serde(default, rename = "whenEnvUnset")]
        when_env_unset: Option<String>,
        #[serde(default)]
        entry: Option<EntryPolicy>,
    },
    Barrier {
        path: String,
    },
}

impl SourceSpec {
    pub fn path_template(&self) -> &str {
        match self {
            SourceSpec::Config { path, .. } => path,
            SourceSpec::Barrier { path } => path,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CliPolicy {
    pub add: Vec<String>,
    pub remove: Vec<String>,
    pub stdin: Option<String>,
    pub success_requires: Option<String>,
    pub already_exists: Vec<String>,
    pub not_found: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AutoMode {
    BinaryOrDesktop,
    BinaryOrAbsoluteEnvDir,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AutoDiscovery {
    pub mode: AutoMode,
    #[serde(default)]
    pub env: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostSpec {
    pub id: String,
    pub display_name: String,
    pub aliases: Vec<String>,
    pub binaries: Vec<String>,
    pub desktop_paths: Vec<String>,
    #[serde(default)]
    pub auto_discovery: Option<AutoDiscovery>,
    #[serde(default)]
    pub env: BTreeMap<String, EnvVarPolicy>,
    pub accepted_types: Vec<String>,
    pub sources: Vec<SourceSpec>,
    #[serde(default)]
    pub cli: Option<CliPolicy>,
}

impl HostSpec {
    pub fn writable_source_index(&self) -> Option<usize> {
        self.sources
            .iter()
            .position(|s| matches!(s, SourceSpec::Config { writable: true, .. }))
    }

    pub fn writable_source(&self) -> Option<&SourceSpec> {
        self.writable_source_index().map(|i| &self.sources[i])
    }
}

const EMBEDDED: &str = include_str!("hosts.generated.json");

impl Catalog {
    pub fn load() -> Result<Catalog> {
        let catalog: Catalog = serde_json::from_str(EMBEDDED)
            .map_err(|e| Failure::new(Category::InvalidConfig, format!("embedded catalog: {e}")))?;
        catalog.validate()?;
        Ok(catalog)
    }

    pub fn validate(&self) -> Result<()> {
        let mut seen = BTreeSet::new();
        for host in &self.hosts {
            if host.id.is_empty() {
                return Err(Failure::new(Category::InvalidConfig, "empty host id"));
            }
            let mut names = vec![host.id.clone()];
            names.extend(host.aliases.iter().cloned());
            for name in names {
                if !seen.insert(name.to_lowercase()) {
                    return Err(Failure::new(
                        Category::InvalidConfig,
                        format!("duplicate host name or alias: {name}"),
                    ));
                }
            }
            for source in &host.sources {
                for var in template_vars(source.path_template()) {
                    if !host.env.contains_key(&var) {
                        return Err(Failure::new(
                            Category::InvalidConfig,
                            format!("{}: template variable {var} has no env policy", host.id),
                        ));
                    }
                }
                if let SourceSpec::Config {
                    container,
                    nested_container,
                    writable: true,
                    format,
                    entry,
                    ..
                } = source
                {
                    if *format != ConfigFormat::Json || entry.is_none() {
                        return Err(Failure::new(
                            Category::InvalidConfig,
                            format!(
                                "{}: writable source must be JSON with an entry policy",
                                host.id
                            ),
                        ));
                    }
                    if let Some(nested) = nested_container {
                        if nested.len() <= container.len() || !nested.starts_with(container) {
                            return Err(Failure::new(
                                Category::InvalidConfig,
                                format!("{}: nestedContainer must extend container", host.id),
                            ));
                        }
                    }
                }
            }
            for path in &host.desktop_paths {
                for var in template_vars(path) {
                    if !host.env.contains_key(&var) {
                        return Err(Failure::new(
                            Category::InvalidConfig,
                            format!("{}: desktop path variable {var} has no env policy", host.id),
                        ));
                    }
                }
            }
            if let Some(auto) = &host.auto_discovery {
                if auto.mode == AutoMode::BinaryOrAbsoluteEnvDir {
                    let env = auto.env.as_deref().ok_or_else(|| {
                        Failure::new(
                            Category::InvalidConfig,
                            format!("{}: autoDiscovery.env is required", host.id),
                        )
                    })?;
                    if !host.env.contains_key(env) {
                        return Err(Failure::new(
                            Category::InvalidConfig,
                            format!("{}: autoDiscovery.env {env} has no env policy", host.id),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn host_by_name(&self, name: &str) -> Option<&HostSpec> {
        self.host_index_by_name(name)
            .map(|index| &self.hosts[index])
    }

    pub fn host_index_by_name(&self, name: &str) -> Option<usize> {
        let normalized = name.trim().to_lowercase();
        self.hosts.iter().position(|h| {
            h.id.to_lowercase() == normalized
                || h.aliases.iter().any(|a| a.to_lowercase() == normalized)
        })
    }

    pub fn resolve_selection(&self, names: &[String]) -> Result<Vec<usize>> {
        let mut chosen = BTreeSet::new();
        for name in names {
            let index = self.host_index_by_name(name).ok_or_else(|| {
                Failure::new(Category::UnknownHost, format!("unknown host: {name}"))
            })?;
            chosen.insert(index);
        }
        Ok(chosen.into_iter().collect())
    }
}

pub fn template_vars(template: &str) -> Vec<String> {
    if let Some(rest) = template.strip_prefix('$') {
        let name = rest.split('/').next().unwrap_or(rest);
        return vec![name.to_string()];
    }
    Vec::new()
}
