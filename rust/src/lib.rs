pub mod conformance;
mod engine;
mod error;
pub mod faults;
mod format;
mod paths;
pub mod spec;

pub use engine::{
    detect_hosts, display_command, host_present, install_server, install_server_with_prompt_io,
    quote_arg, uninstall_server, CapturePromptIo, DetectOptions, HostDetection, HostOutcome,
    HostSelector, HostState, InstallOptions, OperationReport, Outcome, PromptIo, PromptPolicy,
    Server, StdPromptIo,
};
pub use error::{Category, Failure, Reason, Result};
pub use paths::Context;
pub use spec::{Catalog, HostSpec};
