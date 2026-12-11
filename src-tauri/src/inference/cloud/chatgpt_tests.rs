use super::chatgpt_auth::*;
use super::responses::*;
use super::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

fn jwt(claims: Value) -> String {
    format!(
        "e30.{}.sig",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap())
    )
}

#[test]
fn pkce_challenge_matches_the_rfc_7636_example() {
    assert_eq!(
        pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
}

#[test]
fn the_first_sign_in_registers_loors_and_later_ones_reuse_the_client() {
    let params = |client_id| AuthorizeParams {
        client_id,
        redirect_uri: "http://127.0.0.1:1455/auth/callback",
        state: "st",
        nonce: "no",
        challenge: "ch",
        host_id: "urn:uuid:1",
        login_hint: "",
    };
    let url = reqwest::Url::parse(&authorize_url(&params("dynamic_agent_client"))).unwrap();
    let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert!(url
        .as_str()
        .starts_with("https://auth.openai.com/api/accounts/authorize?"));
    assert_eq!(q["agent_name_hint"], "Loors");
    assert_eq!(q["redirect_uri"], "http://127.0.0.1:1455/auth/callback");
    assert_eq!(q["resource"], "https://api.openai.com/v1");
    assert_eq!(q["code_challenge_method"], "S256");
    assert!(q["scope"]
        .split(' ')
        .any(|s| s == "chatgpt.tokens.use.direct"));
    assert!(q["scope"].split(' ').any(|s| s == "offline_access"));
    assert_eq!(q["ext_agent_host_id"], "urn:uuid:1");

    let again = authorize_url(&params("oaiapp_123"));
    assert!(!again.contains("agent_name_hint"), "only on registration");
}

#[test]
fn the_callback_is_read_only_for_this_attempt() {
    let ok = parse_callback(
        "GET /auth/callback?code=abc&state=s1&scope=openid%20chatgpt.tokens.use.direct&client_id=oaiapp_9 HTTP/1.1",
        "s1",
    )
    .unwrap()
    .unwrap();
    assert_eq!(ok.code, "abc");
    assert_eq!(ok.client_id.as_deref(), Some("oaiapp_9"));
    assert!(has_scope(&ok.scope, PLAN_SCOPE));
    // Another path (a favicon) is answered and ignored.
    assert_eq!(
        parse_callback("GET /favicon.ico HTTP/1.1", "s1").unwrap(),
        None
    );
    // A different state is refused before anything else is read.
    assert!(parse_callback("GET /auth/callback?code=abc&state=other HTTP/1.1", "s1").is_err());
    let denied = parse_callback(
        "GET /auth/callback?error=access_denied&state=s1 HTTP/1.1",
        "s1",
    )
    .unwrap_err();
    assert!(denied.contains("cancelled"), "{denied}");
    assert!(parse_callback("GET /auth/callback?state=s1 HTTP/1.1", "s1").is_err());
}

#[test]
fn the_id_token_must_be_from_openai_for_this_client_and_attempt() {
    let good = json!({"iss": ISSUER, "aud": "oaiapp_1", "exp": 2000, "nonce": "n1", "sub": "user-1", "email": "a@b.c"});
    let identity = check_id_token(&jwt(good.clone()), "oaiapp_1", "n1", 1000).unwrap();
    assert_eq!(identity.subject, "user-1");
    assert_eq!(identity.email, "a@b.c");
    let with = |key: &str, value: Value| {
        let mut claims = good.clone();
        claims[key] = value;
        jwt(claims)
    };
    assert!(check_id_token(
        &with("iss", json!("https://evil.example")),
        "oaiapp_1",
        "n1",
        1000
    )
    .is_err());
    assert!(check_id_token(&with("aud", json!("oaiapp_2")), "oaiapp_1", "n1", 1000).is_err());
    assert!(check_id_token(
        &with("aud", json!(["x", "oaiapp_1"])),
        "oaiapp_1",
        "n1",
        1000
    )
    .is_ok());
    assert!(check_id_token(&with("nonce", json!("n2")), "oaiapp_1", "n1", 1000).is_err());
    assert!(check_id_token(&with("exp", json!(10)), "oaiapp_1", "n1", 1000).is_err());
    assert!(check_id_token("not-a-jwt", "oaiapp_1", "n1", 1000).is_err());
}

#[test]
fn the_account_file_keeps_no_token_and_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chatgpt_account.json");
    let account = Account {
        host_id: "urn:uuid:x".into(),
        client_id: "oaiapp_1".into(),
        email: "a@b.c".into(),
        subject: "user-1".into(),
        scopes: "openid chatgpt.tokens.use.direct".into(),
        refresh_ref: "keyring:loors-v1:ab:cd".into(),
    };
    save_account_to(&path, &account).unwrap();
    assert_eq!(load_account_from(&path).unwrap(), account);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn dead_refresh_tokens_are_told_apart_from_passing_failures() {
    assert!(is_dead_refresh("invalid_grant"));
    assert!(is_dead_refresh("refresh_token_reused"));
    assert!(!is_dead_refresh("invalid_client"));
    assert!(!is_dead_refresh(""));
}

fn message(role: &str, content: &str) -> ChatMessage {
    ChatMessage {
        role: role.into(),
        content: Some(content.into()),
        tool_calls: None,
        tool_call_id: None,
        image_paths: vec![],
    }
}

#[test]
fn the_request_follows_the_plan_route_rules() {
    let mut assistant = message("assistant", "");
    assistant.tool_calls = Some(vec![ToolCall {
        id: "call_1".into(),
        call_type: "function".into(),
        function: ToolCallFunction {
            name: "read_file".into(),
            arguments: "{\"path\":\"a\"}".into(),
        },
    }]);
    let mut tool = message("tool", "contents");
    tool.tool_call_id = Some("call_1".into());
    let request = ChatRequest {
        messages: vec![
            message("system", "Be brief."),
            message("user", "Read a"),
            assistant,
            tool,
        ],
        tools: vec![
            json!({"type": "function", "function": {"name": "read_file", "description": "Reads", "parameters": {"type": "object"}}}),
        ],
        temperature: 0.2,
        top_p: Some(0.9),
        max_tokens: Some(100),
        min_p: None,
        repeat_penalty: None,
        seed: None,
        reasoning_effort: Some("high".into()),
    };
    let body = responses_body("gpt-x", &request).unwrap();
    assert_eq!(body["store"], json!(false));
    assert_eq!(body["stream"], json!(true));
    assert_eq!(body["instructions"], json!("Be brief."));
    for refused in [
        "temperature",
        "top_p",
        "max_output_tokens",
        "previous_response_id",
        "user",
    ] {
        assert!(
            body.get(refused).is_none(),
            "{refused} is refused on the plan route"
        );
    }
    let input = body["input"].as_array().unwrap();
    assert!(input
        .iter()
        .all(|item| item.get("role") != Some(&json!("system"))));
    assert_eq!(input[0], json!({"role": "user", "content": "Read a"}));
    assert_eq!(input[1]["type"], "function_call");
    assert_eq!(input[1]["call_id"], "call_1");
    assert_eq!(
        input[2],
        json!({"type": "function_call_output", "call_id": "call_1", "output": "contents"})
    );
    assert_eq!(body["tools"][0]["name"], "read_file");
    assert_eq!(body["tools"][0]["strict"], json!(false));
    assert_eq!(body["reasoning"]["effort"], "high");
}

fn run(events: &[Value]) -> (Result<ChatResponse, String>, String) {
    let mut state = ResponsesStreamState::default();
    let mut seen = String::new();
    let mut on_token = |_: bool, t: &str| seen.push_str(t);
    for event in events {
        if let Err(err) = state.apply_event(event, &mut on_token) {
            return (Err(err), seen);
        }
    }
    (state.finish("gpt-x"), seen)
}

#[test]
fn a_streamed_answer_with_a_tool_call_is_put_together() {
    let (response, seen) = run(&[
        json!({"type": "response.output_text.delta", "delta": "Hola"}),
        json!({"type": "response.output_item.done", "item": {"type": "function_call", "call_id": "c1", "name": "read_file", "arguments": "{\"path\":\"a\"}"}}),
        json!({"type": "response.completed", "response": {"usage": {"input_tokens": 12, "output_tokens": 3}}}),
    ]);
    let response = response.unwrap();
    assert_eq!(seen, "Hola");
    assert_eq!(response.content, "Hola");
    assert_eq!(response.finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!(response.tool_calls[0].id, "c1");
    assert_eq!(response.prompt_tokens, Some(12));
}

#[test]
fn a_stream_without_completion_or_with_a_failure_is_an_error() {
    let (unfinished, _) = run(&[json!({"type": "response.output_text.delta", "delta": "Ho"})]);
    assert!(unfinished.is_err());
    let (failed, _) = run(&[
        json!({"type": "response.failed", "response": {"error": {"code": "subscription_sharing_usage_limit_exceeded", "message": "x"}}}),
    ]);
    let err = failed.unwrap_err();
    assert!(err.contains("chatgpt.com/settings/usage"), "{err}");
    // Waiting a few seconds does not lift a plan limit: it must not look retryable.
    assert_eq!(classify_failure(&err), Failure::Fatal);
    let unavailable = plan_error(Some(503), "subscription_sharing_usage_unavailable", "", "");
    assert_eq!(classify_failure(&unavailable), Failure::Unavailable);
    let (cut, _) = run(&[
        json!({"type": "response.incomplete", "response": {"incomplete_details": {"reason": "max_output_tokens"}}}),
    ]);
    assert_eq!(cut.unwrap().finish_reason.as_deref(), Some("length"));
}

#[test]
fn only_listed_models_are_offered() {
    let value = json!({"models": [
        {"slug": "gpt-a", "display_name": "A", "visibility": "list"},
        {"slug": "gpt-hidden", "display_name": "H", "visibility": "hide"},
        {"slug": "gpt-b", "display_name": "B", "visibility": "list"}
    ]});
    assert_eq!(plan_model_slugs(&value), vec!["gpt-a", "gpt-b"]);
}

#[test]
fn plan_usage_is_not_priced_per_token() {
    assert_eq!(
        crate::inference::estimate_cost_microusd(
            &format!("{PLAN_COST_PREFIX}gpt-5"),
            1_000_000,
            1_000_000
        ),
        0
    );
}

#[test]
fn the_plan_provider_is_built_in_and_needs_no_key() {
    let provider = default_providers()
        .into_iter()
        .find(|p| p.id == "chatgpt")
        .unwrap();
    assert_eq!(provider.kind, CHATGPT_PLAN_KIND);
    assert!(provider.api_key.is_empty());
}
