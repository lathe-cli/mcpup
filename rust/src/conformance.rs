use crate::engine::{
    detect_hosts, install_server_with_prompt_io, uninstall_server, DetectOptions, HostOutcome,
    HostDetection, InstallOptions, OperationReport,
};
use crate::error::{single_line, Category, Failure};
use crate::engine::{CapturePromptIo, HostSelector, PromptPolicy, Server};
use crate::paths::Context;
use crate::spec::Catalog;
use serde::{Deserialize, Serialize};
use std::io::BufRead;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    operation: String,
    #[serde(default)]
    server: Option<ServerRequest>,
    #[serde(default)]
    hosts: Option<HostsRequest>,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    prompt: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerRequest {
    name: String,
    #[serde(default)]
    executable: String,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum HostsRequest {
    One(String),
    Many(Vec<String>),
}

#[derive(Debug, Serialize)]
struct Response {
    operation: Option<String>,
    ok: bool,
    canceled: bool,
    error: Option<String>,
    message: Option<String>,
    messages: Vec<String>,
    results: Vec<ResultEntry>,
}

#[derive(Debug, Serialize)]
struct ResultEntry {
    host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<String>,
    changed: Option<bool>,
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
}

impl ResultEntry {
    fn detection(detection: HostDetection) -> Self {
        Self {
            host: detection.host,
            state: Some(detection.state.as_str().to_string()),
            reason: detection.reason,
            outcome: None,
            changed: None,
            error: None,
            message: None,
            command: None,
            path: None,
        }
    }

    fn outcome(outcome: HostOutcome) -> Self {
        Self {
            host: outcome.host,
            state: None,
            reason: None,
            outcome: Some(outcome.outcome.as_str().to_string()),
            changed: Some(outcome.changed),
            error: outcome.error.map(|category| category.as_str().to_string()),
            message: outcome.message,
            command: outcome.command,
            path: outcome.path,
        }
    }
}

fn escape_unsafe_output(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        let unsafe_char = c.is_control()
            || matches!(
                c,
                '\u{061C}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{2028}'..='\u{202E}'
                    | '\u{2060}'..='\u{206F}'
                    | '\u{FEFF}'
                    | '\u{FFF9}'..='\u{FFFB}'
            );
        if unsafe_char {
            escaped.push_str(&format!("\\u{:04x}", c as u32));
        } else {
            escaped.push(c);
        }
    }
    escaped
}

fn emit(response: Response) -> ! {
    let text = serde_json::to_string(&response).expect("serialize response");
    println!("{}", escape_unsafe_output(&text));
    std::process::exit(0);
}

fn error_response(operation: Option<&str>, failure: &Failure) -> ! {
    emit(Response {
        operation: operation.map(|op| op.to_string()),
        ok: false,
        canceled: false,
        error: Some(failure.category.as_str().to_string()),
        message: Some(single_line(&failure.message)),
        messages: Vec::new(),
        results: Vec::new(),
    })
}

fn invalid(message: impl Into<String>) -> Failure {
    Failure::new(Category::InvalidRequest, message)
}

fn parse_hosts(request: &Request) -> Result<HostSelector, Failure> {
    match &request.hosts {
        None => Ok(HostSelector::Auto),
        Some(HostsRequest::One(value)) => {
            if crate::engine::is_auto_selector(value) {
                Ok(HostSelector::Auto)
            } else {
                Ok(HostSelector::Explicit(vec![value.clone()]))
            }
        }
        Some(HostsRequest::Many(names)) => {
            if names.is_empty() || names.iter().any(|name| crate::engine::is_auto_selector(name)) {
                Ok(HostSelector::Auto)
            } else {
                Ok(HostSelector::Explicit(names.clone()))
            }
        }
    }
}

fn parse_server(request: &Request) -> Result<Server, Failure> {
    let server = request
        .server
        .as_ref()
        .ok_or_else(|| invalid("server is required"))?;
    Ok(Server::new(server.name.clone(), server.executable.clone()).with_args(server.args.clone()))
}

fn report_response(operation: &str, report: OperationReport) -> Response {
    Response {
        operation: Some(operation.to_string()),
        ok: report.ok,
        canceled: report.canceled,
        error: None,
        message: None,
        messages: report.messages,
        results: report
            .results
            .into_iter()
            .map(ResultEntry::outcome)
            .collect(),
    }
}

pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 || args[1] != "conformance" {
        eprintln!("usage: mcpup conformance '<request-json>'");
        std::process::exit(2);
    }
    let request: Request = match serde_json::from_str(&args[2]) {
        Ok(request) => request,
        Err(error) => error_response(None, &invalid(format!("invalid request: {error}"))),
    };
    let operation = request.operation.as_str();
    if !matches!(operation, "detect" | "install" | "uninstall") {
        error_response(None, &invalid(format!("unknown operation: {operation}")));
    }
    let catalog = match Catalog::load() {
        Ok(catalog) => catalog,
        Err(failure) => error_response(Some(operation), &failure),
    };
    let context = match Context::from_process() {
        Ok(context) => context,
        Err(failure) => error_response(Some(operation), &failure),
    };
    let hosts = match parse_hosts(&request) {
        Ok(hosts) => hosts,
        Err(failure) => error_response(Some(operation), &failure),
    };
    match operation {
        "detect" => {
            let server_name = request
                .server
                .as_ref()
                .map(|server| server.name.clone())
                .unwrap_or_default();
            let options = DetectOptions::new(server_name, hosts);
            match detect_hosts(&catalog, &context, &options) {
                Ok(detections) => emit(Response {
                    operation: Some(operation.to_string()),
                    ok: true,
                    canceled: false,
                    error: None,
                    message: None,
                    messages: Vec::new(),
                    results: detections
                        .into_iter()
                        .map(ResultEntry::detection)
                        .collect(),
                }),
                Err(failure) => error_response(Some(operation), &failure),
            }
        }
        "install" => {
            let server = match parse_server(&request) {
                Ok(server) => server,
                Err(failure) => error_response(Some(operation), &failure),
            };
            let (policy, assume_tty) = match request.prompt.as_deref() {
                None | Some("never") => (PromptPolicy::Never, false),
                Some("terminal") => (PromptPolicy::TerminalDefaultNo, false),
                Some("assume-tty") => (PromptPolicy::TerminalDefaultNo, true),
                Some(other) => error_response(
                    Some(operation),
                    &invalid(format!("unsupported prompt mode: {other}")),
                ),
            };
            let mut input = String::new();
            if assume_tty && !request.dry_run {
                let stdin = std::io::stdin();
                let _ = stdin.lock().read_line(&mut input);
            }
            let options = InstallOptions::new(server, hosts)
                .with_dry_run(request.dry_run)
                .with_prompt(policy)
                .with_assume_tty(assume_tty);
            let mut io = CapturePromptIo {
                input,
                output: Vec::new(),
            };
            match install_server_with_prompt_io(&catalog, &context, &options, &mut io) {
                Ok(report) => emit(report_response(operation, report)),
                Err(failure) => error_response(Some(operation), &failure),
            }
        }
        "uninstall" => {
            let server = match parse_server(&request) {
                Ok(server) => server,
                Err(failure) => error_response(Some(operation), &failure),
            };
            let options = InstallOptions::new(server, hosts)
                .with_dry_run(request.dry_run)
                .with_prompt(PromptPolicy::Never);
            match uninstall_server(&catalog, &context, &options) {
                Ok(report) => emit(report_response(operation, report)),
                Err(failure) => error_response(Some(operation), &failure),
            }
        }
        _ => unreachable!(),
    }
}
