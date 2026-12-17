use super::*;

pub(crate) mod a_connection;
mod an_mcp;
use self::a_connection::*;

#[tokio::test]
async fn a_publisher_can_only_add_accounts_with_a_named_secret() {
    let _env = a_connection::ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("LOORS_DATA_DIR", dir.path());
    let connection = |secret: &str| Connection {
        id: "erp".into(),
        grant: "client_credentials".into(),
        client_id: "app".into(),
        client_secret: secret.into(),
        token_url: "https://id.example.com/token".into(),
        allowed_hosts: vec!["api.example.com".into()],
        ..Default::default()
    };
    assert!(create_connection(connection("${LOORS_TOKEN}")).is_err());
    create_connection(connection("${secret:erp}")).unwrap();
    let again = create_connection(connection("${secret:erp}")).unwrap_err();
    assert!(again.contains("already"), "{again}");
    save_connection(connection("${secret:other}")).unwrap();

    // The same through a request, which is where the role is decided.
    let state = crate::headless::HeadlessState::new(Some("secret-token-123".to_string()), None);
    let request = serde_json::json!({ "connection": connection("${LOORS_TOKEN}") });
    let refused = crate::headless::dispatch_rpc_as(
        state,
        crate::headless::RpcAccess::Deploy,
        "save_connection",
        request,
    )
    .await;
    assert!(refused.unwrap_err().contains("${secret:name}"));
    std::env::remove_var("LOORS_DATA_DIR");
}
