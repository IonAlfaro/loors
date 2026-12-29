use super::*;
use crate::inference::cloud::RETAINED_API_KEY;
use std::collections::HashMap;

#[test]
fn environment_expansion_is_bounded_and_non_recursive() {
    assert_eq!(
        expand_env_vars_with("a${TOKEN}b", |_| Some("${OTHER}".into())).unwrap(),
        "a${OTHER}b"
    );
    assert!(expand_env_vars_with("${MISSING}", |_| None).is_err());
    assert!(expand_env_vars_with("${TOKEN", |_| None).is_err());
    assert!(expand_env_vars_with("${TOKEN}", |_| Some("x".repeat(4097))).is_err());
}

#[cfg(unix)]
#[test]
fn config_rejects_symlinks_and_uses_private_permissions() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    save_mcp_servers_to(&path, &[]).unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let link = dir.path().join("link.json");
    symlink(&path, &link).unwrap();
    assert!(save_mcp_servers_to(&link, &[]).is_err());
}

#[test]
fn mcp_argument_binding_rejects_position_command_and_vector_changes() {
    let mut config = McpServerConfig {
        name: "test".into(),
        command: "npx".into(),
        args: vec!["a".into(), "b".into()],
        env: HashMap::new(),
        allowed_tools: vec![],
        ..Default::default()
    };
    let binding = mcp_arg_binding(&config, 0);
    assert_ne!(binding, mcp_arg_binding(&config, 1));
    config.command = "python".into();
    assert_ne!(binding, mcp_arg_binding(&config, 0));
    config.command = "npx".into();
    config.args.push("c".into());
    assert_ne!(binding, mcp_arg_binding(&config, 0));
    config.args = vec![format!("keyring:loors-v1:{binding}:{}", "a".repeat(32))];
    assert!(resolve_mcp_arguments(&config).is_err());
    config.args = vec![RETAINED_API_KEY.into()];
    assert!(resolve_mcp_arguments(&config).is_err());
}

#[test]
fn mcp_binding_changes_with_command_arguments_and_environment_name() {
    let mut config = McpServerConfig {
        name: "test".into(),
        command: "npx".into(),
        args: vec!["server-a".into()],
        env: HashMap::new(),
        allowed_tools: vec![],
        ..Default::default()
    };
    let original = mcp_env_binding(&config, "TOKEN");
    assert_ne!(original, mcp_env_binding(&config, "OTHER"));
    config.args.push("server-b".into());
    assert_ne!(original, mcp_env_binding(&config, "TOKEN"));
    let reference = format!("keyring:loors-v1:{original}:{}", "a".repeat(32));
    assert!(resolve_mcp_env(&config, "TOKEN", &reference).is_err());
    assert!(resolve_mcp_env(&config, "TOKEN", RETAINED_API_KEY).is_err());
}

#[test]
fn debug_output_does_not_expose_credentials() {
    let config = McpServerConfig {
        name: "test".into(),
        command: "secret-command".into(),
        args: vec!["secret-argument".into()],
        env: HashMap::from([("TOKEN".into(), "secret-token".into())]),
        allowed_tools: vec![],
        ..Default::default()
    };
    assert!(!format!("{config:?}").contains("secret-"));
}

#[test]
fn saves_and_loads_mcp_servers() {
    let tmp = std::env::temp_dir().join(format!(
        "loors-mcp-test-{}.json",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    ));
    let list = vec![SavedMcpServer {
        id: "mcp-1".into(),
        name: "filesystem".into(),
        enabled: true,
        command: "npx".into(),
        // Persistence test must not require a real OS keyring in CI.
        args: vec![],
        env: HashMap::new(),
        allowed_tools: vec![],
        url: String::new(),
        connection: String::new(),
        headers: HashMap::new(),
        allow_private_network: false,
    }];
    save_mcp_servers_to(&tmp, &list).unwrap();
    let loaded = load_mcp_servers_from(&tmp);
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].name, "filesystem");
    assert!(loaded[0].enabled);
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn saving_over_a_damaged_file_keeps_a_copy_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp.json");
    let damaged = r#"[{"id":"mine","name":"#;
    std::fs::write(&path, damaged).unwrap();
    save_mcp_servers_to(&path, &[]).unwrap();
    let copy = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|found| *found != path)
        .unwrap();
    assert_eq!(std::fs::read_to_string(copy).unwrap(), damaged);
}
