# mcpup

Shared installer SDK for local stdio MCP servers across coding agent hosts.
One catalog describes how each host stores its MCP configuration. The SDK
detects installed hosts and installs or uninstalls a server for the selected
hosts.

```rust
use mcpup::{install_server, Catalog, Context, HostSelector, InstallOptions, Server};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let catalog = Catalog::load()?;
    let ctx = Context::from_process()?;
    let report = install_server(
        &catalog,
        &ctx,
        &InstallOptions::new(
            Server::new("my-server", "my-server").with_args(vec!["serve".into()]),
            HostSelector::Auto,
        ),
    )?;
    for host in &report.results {
        println!("{}: {}", host.host, host.outcome.as_str());
    }
    Ok(())
}
```

The host catalog is generated from `spec/hosts.json` and embedded at compile
time. See the repository for the catalog, the conformance suite, and the
architecture document.

`detect_hosts` reports server configuration state per host: `HostState::Missing`
means no applicable configuration source contains the requested server entry. It
does not mean the host binary is missing from `PATH`. For `install_server` and
`uninstall_server`, `HostSelector::Auto` selects only present hosts that have a
resolved CLI binary on `PATH` or a writable configuration source.
