use crate::error::Reason;
use crate::spec::ConfigFormat;
use serde_json::{Map, Value};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

const MAX_CONFIG_BYTES: u64 = 8 * 1024 * 1024;

pub enum Doc {
    Missing,
    Value(Map<String, Value>),
    Indeterminate(Reason),
}

pub fn read_doc(path: &Path, format: ConfigFormat, writable: bool) -> Doc {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Doc::Missing,
        Err(_) => return Doc::Indeterminate(Reason::Unreadable),
    };
    if !metadata.is_file() || metadata.len() > MAX_CONFIG_BYTES {
        return Doc::Indeterminate(Reason::Unreadable);
    }
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Doc::Missing,
        Err(_) => return Doc::Indeterminate(Reason::Unreadable),
    };
    let mut text = String::new();
    if file
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_string(&mut text)
        .is_err()
    {
        return Doc::Indeterminate(Reason::Unreadable);
    }
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Doc::Indeterminate(Reason::Unreadable);
    }
    if text.trim().is_empty() {
        return Doc::Value(Map::new());
    }
    let parsed = match format {
        ConfigFormat::Json => parse_json(&text, writable),
        ConfigFormat::Toml => parse_toml(&text),
        ConfigFormat::Yaml => parse_yaml(&text),
    };
    match parsed {
        Ok(value) => match value {
            Value::Object(map) => Doc::Value(map),
            _ => Doc::Indeterminate(Reason::InvalidConfig),
        },
        Err(reason) => Doc::Indeterminate(reason),
    }
}

fn parse_json(text: &str, writable: bool) -> Result<Value, Reason> {
    match serde_json::from_str::<Value>(text) {
        Ok(value) => Ok(value),
        Err(_) => {
            let Some(stripped) = strip_jsonc(text) else {
                return Err(Reason::MalformedConfig);
            };
            match serde_json::from_str::<Value>(&stripped) {
                Ok(_) if writable => Err(Reason::NotLossless),
                Ok(value) => Ok(value),
                Err(_) => Err(Reason::MalformedConfig),
            }
        }
    }
}

fn parse_toml(text: &str) -> Result<Value, Reason> {
    let value: toml::Value = toml::from_str(text).map_err(|_| Reason::MalformedConfig)?;
    serde_json::to_value(value).map_err(|_| Reason::MalformedConfig)
}

fn parse_yaml(text: &str) -> Result<Value, Reason> {
    let mut options = serde_saphyr::Options::default();
    options.merge_keys = serde_saphyr::MergeKeyPolicy::AsOrdinary;
    let value: Value =
        serde_saphyr::from_str_with_options(text, options).map_err(|_| Reason::MalformedConfig)?;
    if value.is_null() {
        return Ok(Value::Object(Map::new()));
    }
    Ok(value)
}

pub fn strip_jsonc(text: &str) -> Option<String> {
    let without_comments = strip_comments(text);
    strip_trailing_commas(&without_comments)
}

fn strip_comments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                if chars[i] == '\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

fn strip_trailing_commas(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == '}' || chars[j] == ']') {
                i += 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    if in_string {
        return None;
    }
    Some(out)
}

fn walk<'a>(
    root: &'a Map<String, Value>,
    path: &[String],
) -> Result<Option<&'a Map<String, Value>>, Reason> {
    if path.is_empty() {
        return Ok(Some(root));
    }
    let mut current = root;
    for (index, key) in path.iter().enumerate() {
        let Some(value) = current.get(key) else {
            return Ok(None);
        };
        let Value::Object(map) = value else {
            return Err(Reason::InvalidConfig);
        };
        if index + 1 == path.len() {
            return Ok(Some(map));
        }
        current = map;
    }
    Ok(None)
}

fn nested_key<'a>(container: &[String], nested: &'a [String]) -> Option<&'a str> {
    if nested.len() > container.len() && nested.starts_with(container) {
        nested.get(container.len()).map(String::as_str)
    } else {
        None
    }
}

pub fn locate_container<'a>(
    root: &'a Map<String, Value>,
    container: &[String],
    nested: Option<&[String]>,
) -> Result<Option<&'a Map<String, Value>>, Reason> {
    let Some(top) = walk(root, container)? else {
        return Ok(None);
    };
    if let Some(nested_path) = nested {
        if let Some(key) = nested_key(container, nested_path) {
            if top.contains_key(key) {
                return walk(root, nested_path);
            }
        }
    }
    Ok(Some(top))
}

pub fn container_path(
    root: &Map<String, Value>,
    container: &[String],
    nested: Option<&[String]>,
) -> Result<Vec<String>, Reason> {
    if let Some(nested_path) = nested {
        if let Some(top) = walk(root, container)? {
            if let Some(key) = nested_key(container, nested_path) {
                if top.contains_key(key) {
                    return Ok(nested_path.to_vec());
                }
            }
        }
    }
    Ok(container.to_vec())
}

pub fn entry_is_non_stdio(
    entry: &Map<String, Value>,
    url_keys: &[String],
    stdio_transport: &str,
    accepted_types: &[String],
) -> bool {
    if url_keys.iter().any(|key| entry.contains_key(key)) {
        return true;
    }
    if let Some(value) = entry.get("type") {
        match value.as_str() {
            Some(text) if accepted_types.iter().any(|accepted| accepted == text) => {}
            _ => return true,
        }
    }
    if let Some(value) = entry.get("transport") {
        match value.as_str() {
            Some(text) if text == stdio_transport => {}
            _ => return true,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_yaml_handles_null_comments_merge_keys_and_errors() {
        assert_eq!(parse_yaml("null\n").unwrap(), Value::Object(Map::new()));
        assert_eq!(
            parse_yaml("# comment only\n").unwrap(),
            Value::Object(Map::new())
        );

        let mapping = parse_yaml("mcp_servers:\n  confer:\n    command: confer\n").unwrap();
        assert_eq!(mapping["mcp_servers"]["confer"]["command"], "confer");

        let merge_doc = parse_yaml("base: &b\n  command: base\nmcp_servers:\n  <<: *b\n").unwrap();
        assert!(merge_doc["mcp_servers"].get("command").is_none());
        assert_eq!(merge_doc["mcp_servers"]["<<"]["command"], "base");

        assert!(matches!(
            parse_yaml("mcp_servers: [\n"),
            Err(Reason::MalformedConfig)
        ));
        assert!(matches!(
            parse_yaml("a: 1\n---\nb: 2\n"),
            Err(Reason::MalformedConfig)
        ));
        assert!(matches!(
            parse_yaml("a: 1\na: 2\n"),
            Err(Reason::MalformedConfig)
        ));
    }
}
