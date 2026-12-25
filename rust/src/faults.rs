pub fn dropped(name: &str) -> bool {
    if !cfg!(feature = "fault-injection") {
        return false;
    }
    std::env::var("MCPUP_FAULT_DROP")
        .map(|value| value.split(',').any(|part| part.trim() == name))
        .unwrap_or(false)
}
