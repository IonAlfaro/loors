use super::*;

pub(crate) mod authorization;
mod mail_and_mcp;
use self::authorization::*;

#[tokio::test]
async fn a_publisher_can_only_add_accounts_without_a_secret() {
    let _env = authorization::ENV_LOCK.lock().await;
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
    // A stored secret would go to the token address the publisher wrote.
    assert!(create_connection(connection("${secret:erp}")).is_err());
    // A person signing in needs no client secret.
    let person = Connection {
        id: "mail".into(),
        preset: "ms365".into(),
        grant: "device_code".into(),
        client_id: "app".into(),
        ..Default::default()
    };
    create_connection(person.clone()).unwrap();
    let again = create_connection(person).unwrap_err();
    assert!(again.contains("already"), "{again}");
    save_connection(connection("${secret:other}")).unwrap();

    // Nor may the server be sent to its own network through the sign-in address.
    for inside in ["http://127.0.0.1:7700/token", "https://10.0.0.5/token"] {
        let person = Connection {
            id: "inside".into(),
            grant: "device_code".into(),
            client_id: "app".into(),
            token_url: inside.into(),
            device_url: "https://93.184.216.34/device".into(),
            allowed_hosts: vec!["api.example.com".into()],
            ..Default::default()
        };
        let refused = create_public_connection(person).await.unwrap_err();
        assert!(refused.contains("full role"), "{refused}");
    }
    let metadata = post_form("Token endpoint", "http://169.254.169.254/token", &[]).await;
    assert!(metadata.unwrap_err().contains("refused"));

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
    assert!(refused.unwrap_err().contains("full role"));
    std::env::remove_var("LOORS_DATA_DIR");
}
