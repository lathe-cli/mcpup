use crate::error::{Category, Failure, Result};
use crate::spec::{
    EmptyPolicy, EnvPathPolicy, EnvVarPolicy, HostSpec, RelativePolicy, TildePolicy,
};
use std::collections::{hash_map::RandomState, BTreeMap};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::hash::BuildHasher;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone)]
pub struct Context {
    pub home: PathBuf,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    pub path_dirs: Vec<PathBuf>,
}

impl Context {
    pub fn from_process() -> Result<Self> {
        let env: BTreeMap<String, String> = env::vars_os()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.to_string_lossy().into_owned(),
                )
            })
            .collect();
        let home = env
            .get("HOME")
            .or_else(|| env.get("USERPROFILE"))
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| Failure::new(Category::InvalidRequest, "HOME is not set"))?;
        let cwd = env::current_dir()
            .map_err(|e| Failure::new(Category::IoError, format!("current directory: {e}")))?;
        Ok(Self::with_environment(home, env, cwd))
    }

    pub fn with_environment(
        home: impl Into<PathBuf>,
        env: BTreeMap<String, String>,
        cwd: impl Into<PathBuf>,
    ) -> Self {
        let path_dirs = env
            .get("PATH")
            .map(|value| env::split_paths(value).collect())
            .unwrap_or_default();
        Self {
            home: home.into(),
            env,
            cwd: cwd.into(),
            path_dirs,
        }
    }

    pub fn which(&self, name: &str) -> Option<PathBuf> {
        if name.contains('/') {
            let candidate = PathBuf::from(name);
            return is_executable(&candidate).then_some(candidate);
        }
        self.path_dirs
            .iter()
            .map(|dir| dir.join(name))
            .find(|candidate| is_executable(candidate))
    }

    pub fn display_path(&self, path: &Path) -> String {
        let rendered = if path == self.home {
            "~".to_string()
        } else if let Ok(rest) = path.strip_prefix(&self.home) {
            format!("~/{}", rest.to_string_lossy().replace('\\', "/"))
        } else {
            path.to_string_lossy().replace('\\', "/")
        };
        rendered
    }
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .map(|meta| meta.is_file())
        .unwrap_or(false)
}

enum TemplateRoot<'a> {
    Home(&'a str),
    Var(&'a str, &'a str),
}

fn split_template<'a>(template: &'a str, host: &HostSpec) -> Result<TemplateRoot<'a>> {
    if template == "~" {
        return Ok(TemplateRoot::Home(""));
    }
    if let Some(rest) = template.strip_prefix("~/") {
        return Ok(TemplateRoot::Home(rest));
    }
    if let Some(rest) = template.strip_prefix('$') {
        let (name, suffix) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index + 1..]),
            None => (rest, ""),
        };
        if name.is_empty() {
            return Err(Failure::new(
                Category::InvalidConfig,
                format!("{}: invalid path template {template}", host.id),
            ));
        }
        return Ok(TemplateRoot::Var(name, suffix));
    }
    Err(Failure::new(
        Category::InvalidConfig,
        format!("{}: invalid path template {template}", host.id),
    ))
}

fn join_suffix(base: PathBuf, suffix: &str) -> PathBuf {
    if suffix.is_empty() {
        base
    } else {
        base.join(suffix)
    }
}

fn expand_tilde(value: &str, home: &Path) -> Result<PathBuf> {
    if value == "~" {
        return Ok(home.to_path_buf());
    }
    if let Some(rest) = value.strip_prefix("~/") {
        return Ok(home.join(rest));
    }
    Err(Failure::new(
        Category::InvalidEnv,
        format!("tilde-prefixed path is not allowed: {value}"),
    ))
}

pub(crate) fn effective_policy(
    policy: &EnvVarPolicy,
    template_var: &str,
) -> Result<(String, EnvPathPolicy)> {
    if policy.barrier {
        return Err(Failure::new(
            Category::InvalidConfig,
            format!("{template_var} is a barrier variable, not a path variable"),
        ));
    }
    if cfg!(windows) {
        if let Some(windows) = &policy.windows {
            let env_name = windows
                .env
                .clone()
                .unwrap_or_else(|| template_var.to_string());
            return Ok((env_name, windows.clone()));
        }
    }
    let path_policy = policy.path_policy().ok_or_else(|| {
        Failure::new(
            Category::InvalidConfig,
            format!("{template_var} has no complete path policy"),
        )
    })?;
    Ok((template_var.to_string(), path_policy))
}

fn has_drive_prefix(value: &str) -> bool {
    let mut chars = value.chars();
    matches!((chars.next(), chars.next()), (Some(letter), Some(':')) if letter.is_ascii_alphabetic())
}

fn validate_env_value<'a>(env_name: &str, raw: &'a str) -> Result<&'a str> {
    if raw != raw.trim() {
        return Err(Failure::new(
            Category::InvalidEnv,
            format!("{env_name} must not have leading or trailing whitespace"),
        ));
    }
    if raw.chars().any(crate::error::unsafe_display_char) {
        return Err(Failure::new(
            Category::InvalidEnv,
            format!("{env_name} must not contain control or formatting characters"),
        ));
    }
    if !cfg!(windows) && (raw.contains('\\') || has_drive_prefix(raw)) {
        return Err(Failure::new(
            Category::InvalidEnv,
            format!("{env_name} must use forward-slash paths without a drive prefix: {raw}"),
        ));
    }
    if raw.starts_with("~//") {
        return Err(Failure::new(
            Category::InvalidEnv,
            format!("{env_name} must not have an empty segment after ~: {raw}"),
        ));
    }
    if raw.split(['/', '\\']).any(|segment| segment == "..") {
        return Err(Failure::new(
            Category::InvalidEnv,
            format!("{env_name} must not contain '..' path segments: {raw}"),
        ));
    }
    Ok(raw)
}

pub fn resolve_template(template: &str, host: &HostSpec, ctx: &Context) -> Result<PathBuf> {
    match split_template(template, host)? {
        TemplateRoot::Home(suffix) => Ok(join_suffix(ctx.home.clone(), suffix)),
        TemplateRoot::Var(name, suffix) => {
            let policy = host.env.get(name).ok_or_else(|| {
                Failure::new(
                    Category::InvalidConfig,
                    format!("{}: no env policy for {name}", host.id),
                )
            })?;
            let (env_name, path_policy) = effective_policy(policy, name)?;
            let base = match ctx.env.get(&env_name) {
                None => expand_default(&path_policy.default, &ctx.home)?,
                Some(raw) => {
                    let value = validate_env_value(&env_name, raw)?;
                    if value.is_empty() {
                        match path_policy.empty {
                            EmptyPolicy::Default => {
                                expand_default(&path_policy.default, &ctx.home)?
                            }
                            EmptyPolicy::Reject => {
                                return Err(Failure::new(
                                    Category::InvalidEnv,
                                    format!("{env_name} must not be empty"),
                                ))
                            }
                        }
                    } else if value.starts_with('~') {
                        match path_policy.tilde {
                            TildePolicy::Expand => expand_tilde(value, &ctx.home)?,
                            TildePolicy::Reject => {
                                return Err(Failure::new(
                                    Category::InvalidEnv,
                                    format!("{env_name} must not start with ~: {value}"),
                                ))
                            }
                        }
                    } else if !Path::new(value).is_absolute() {
                        match path_policy.relative {
                            RelativePolicy::Reject => {
                                if crate::faults::dropped("relative-path") {
                                    PathBuf::from(value)
                                } else {
                                    return Err(Failure::new(
                                        Category::InvalidEnv,
                                        format!("{env_name} must be an absolute path: {value}"),
                                    ));
                                }
                            }
                        }
                    } else {
                        PathBuf::from(value)
                    }
                }
            };
            Ok(join_suffix(base, suffix))
        }
    }
}

fn expand_default(default: &str, home: &Path) -> Result<PathBuf> {
    if default.starts_with('~') {
        expand_tilde(default, home)
    } else {
        Ok(PathBuf::from(default))
    }
}

pub fn resolve_desktop(path_template: &str, host: &HostSpec, ctx: &Context) -> Option<PathBuf> {
    resolve_template(path_template, host, ctx).ok()
}

pub fn env_nonempty(ctx: &Context, name: &str) -> bool {
    ctx.env
        .get(name)
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
}

pub fn first_barrier_env(host: &HostSpec, ctx: &Context) -> Option<String> {
    host.env
        .iter()
        .filter(|(_, policy)| policy.barrier)
        .find(|(name, _)| env_nonempty(ctx, name))
        .map(|(name, _)| name.clone())
}

pub fn source_gate(
    when_env_set: &Option<String>,
    when_env_unset: &Option<String>,
    ctx: &Context,
) -> bool {
    if let Some(name) = when_env_set {
        if !env_nonempty(ctx, name) {
            return false;
        }
    }
    if let Some(name) = when_env_unset {
        if env_nonempty(ctx, name) {
            return false;
        }
    }
    true
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
const MAX_TEMP_ATTEMPTS: usize = 16;

fn create_temp_file(parent: &Path, file_name: &str) -> std::io::Result<(PathBuf, File)> {
    let pid = std::process::id();
    let candidates = (0..MAX_TEMP_ATTEMPTS).map(|attempt| {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nonce = RandomState::new().hash_one((pid, counter, attempt));
        parent.join(format!(
            ".{file_name}.mcpup-tmp-{pid}-{counter}-{nonce:016x}"
        ))
    });
    create_temp_file_from(candidates)
}

fn create_temp_file_from<I>(candidates: I) -> std::io::Result<(PathBuf, File)>
where
    I: IntoIterator<Item = PathBuf>,
{
    let mut last_collision = None;
    for candidate in candidates {
        match open_exclusive_temp(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                last_collision = Some(error);
            }
            Err(error) => return Err(error),
        }
    }
    Err(last_collision.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "failed to create unique temporary file",
        )
    }))
}

fn open_exclusive_temp(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let target = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => fs::canonicalize(path)?,
        Ok(_) => path.to_path_buf(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => path.to_path_buf(),
        Err(error) => return Err(error),
    };
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&parent)?;
    let file_name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config".to_string());
    let existing_permissions = fs::metadata(&target).ok().map(|meta| meta.permissions());
    let (temp, mut file) = create_temp_file(&parent, &file_name)?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        if let Some(permissions) = existing_permissions {
            file.set_permissions(permissions)?;
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, &target)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub fn resolve_env_dir(name: &str, host: &HostSpec, ctx: &Context) -> Option<PathBuf> {
    let policy = host.env.get(name)?;
    let (env_name, path_policy) = effective_policy(policy, name).ok()?;
    let raw = ctx.env.get(&env_name)?;
    let value = validate_env_value(&env_name, raw).ok()?;
    if value.is_empty() {
        return None;
    }
    let path = if value.starts_with('~') {
        match path_policy.tilde {
            TildePolicy::Expand => expand_tilde(value, &ctx.home).ok()?,
            TildePolicy::Reject => return None,
        }
    } else {
        PathBuf::from(value)
    };
    path.is_absolute().then_some(path)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn test_dir(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "mcpup-paths-test-{name}-{}-{:016x}",
            std::process::id(),
            RandomState::new().hash_one(name)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn atomic_write_creates_new_file_with_restrictive_mode_and_preserves_existing_modes() {
        let dir = test_dir("modes");
        let fresh = dir.join("fresh.json");
        atomic_write(&fresh, b"{}\n").unwrap();
        let fresh_mode = fs::metadata(&fresh).unwrap().permissions().mode() & 0o777;
        assert_eq!(fresh_mode & 0o177, 0, "unexpected mode {:o}", fresh_mode);

        for mode in [0o600, 0o640] {
            let target = dir.join(format!("existing-{mode:o}.json"));
            fs::write(&target, b"old").unwrap();
            fs::set_permissions(&target, fs::Permissions::from_mode(mode)).unwrap();
            atomic_write(&target, b"new").unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"new");
            assert_eq!(
                fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                mode
            );
        }

        let real = dir.join("real.json");
        let link = dir.join("link.json");
        fs::write(&real, b"before").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        atomic_write(&link, b"after").unwrap();
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(&real).unwrap(), b"after");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn create_temp_file_retries_past_collision_without_deleting_existing_file() {
        let dir = test_dir("collision");
        let existing = dir.join("first");
        let second = dir.join("second");
        fs::write(&existing, b"keep").unwrap();
        let (created, _file) = create_temp_file_from([existing.clone(), second.clone()]).unwrap();
        assert_eq!(created, second);
        assert_eq!(fs::read(&existing).unwrap(), b"keep");
        let exhausted = create_temp_file_from([existing.clone()]).unwrap_err();
        assert_eq!(exhausted.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&existing).unwrap(), b"keep");
        let _ = fs::remove_dir_all(&dir);
    }
}
