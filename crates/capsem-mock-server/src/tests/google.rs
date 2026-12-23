//! Captured AGY1.1.3 declaration/advertisement; synthetic protocol tests only.
use super::*;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";
const CALL_ID: &str = "capsem_google_mcp_echo";

fn payload() -> Value {
    json!({"model":"gemini-3.5-flash-low", "requestType":"agent", "request": {
        "systemInstruction":{"parts":[{"text":"<mcp_servers>\n# capsem\nLazy:\nlocal__echo\nlocal__fetch_http\n</mcp_servers>"}]},
        "contents":[{"role":"user","parts":[{"text":format!("<USER_REQUEST>\nCAPSEM_MCP_PROOF={TOKEN}. Call the Capsem MCP local echo tool.\n</USER_REQUEST>")}]}],
        "tools":[{"functionDeclarations":[{"name":"call_mcp_tool", "parameters": {
            "type":"OBJECT", "properties":{"ServerName":{"type":"STRING"},"ToolName":{"type":"STRING"},
                "Arguments":{},"toolSummary":{"type":"STRING"},"toolAction":{"type":"STRING"}},
            "required":["ServerName","ToolName","Arguments","toolSummary","toolAction"]}}]}]
    }})
}

fn events(body: &[u8]) -> Vec<Value> {
    std::str::from_utf8(body)
        .unwrap()
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn captured_result_request() -> Value {
    serde_json::from_str(include_str!(
        "../../../../tests/fixtures/protocols/google_code_assist/agy_1_1_3_mcp_result_request.json"
    ))
    .unwrap()
}

#[tokio::test]
async fn google_mcp_finishes_the_actual_captured_timestamp_wrapper() {
    let (status, _, body) = routed(
        Method::POST,
        "/v1internal:streamGenerateContent",
        None,
        HeaderMap::new(),
        captured_result_request(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(
        events(&body)[0]["response"]["candidates"][0]["content"]["parts"],
        json!([{"text":"049b8ed775cb49ad8627b8ed953dae39"}])
    );
}

#[tokio::test]
async fn google_mcp_timestamp_wrapper_requires_exact_syntax_valid_dates_order_and_payload() {
    let token = "049b8ed775cb49ad8627b8ed953dae39";
    let wrap = |created: &str, completed: &str, payload: &str| {
        format!("Created At: {created}\nCompleted At: {completed}\n{payload}")
    };
    let cases = [
        (wrap("2026-10-24T03:35:29+02:00", "2026-10-24T02:35:29Z", token), true),
        (
            wrap(
                "2026-10-24T03:35:29.123456789Z",
                "2026-10-24T03:35:29.123456790Z",
                token,
            ),
            true,
        ),
        (wrap("2026-10-24T03:35:29", "2026-10-24T03:35:29Z", token), false),
        (wrap("2026-02-30T03:35:29Z", "2026-10-24T03:35:29Z", token), false),
        (wrap("2026-10-24T03:35:29Z", "2026-10-24T03:35:29+01:00", token), false),
        (wrap("2026-10-24T03:35:29Z", "2026-10-24T03:35:28Z", token), false),
        (wrap("2026-10-24T03:35:29+25:00", "2026-10-24T03:35:29Z", token), false),
        (wrap("2026-10-24T03:35:29Z", "not a date", token), false),
        (
            wrap(
                "2026-10-24T03:35:29Z",
                "2026-10-24T03:35:29Z",
                &format!("permission denied; {token}"),
            ),
            false,
        ),
        (
            wrap("2026-10-24T03:35:29Z", "2026-10-24T03:35:29Z", &format!("{token}\n")),
            false,
        ),
        (
            wrap(
                "2026-10-24T03:35:29Z",
                "2026-10-24T03:35:29Z",
                &format!("{token}\nextra"),
            ),
            false,
        ),
        (
            wrap("2026-10-24T03:35:29Z", "2026-10-24T03:35:29Z", "wrong token"),
            false,
        ),
        (
            format!("Created at: 2026-10-24T03:35:29Z\nCompleted At: 2026-10-24T03:35:29Z\n{token}"),
            false,
        ),
        (
            format!(" Created At: 2026-10-24T03:35:29Z\nCompleted At: 2026-10-24T03:35:29Z\n{token}"),
            false,
        ),
        (
            format!("Created At: 2026-10-24T03:35:29Z\r\nCompleted At: 2026-10-24T03:35:29Z\r\n{token}"),
            false,
        ),
    ];
    for (output, valid) in cases {
        let mut request = captured_result_request();
        request["request"]["contents"][2]["parts"][0]["functionResponse"]["response"]["output"] = json!(output);
        let (status, _, body) = routed(
            Method::POST,
            "/v1internal:streamGenerateContent",
            None,
            HeaderMap::new(),
            request,
        )
        .await;
        assert_eq!(
            status,
            if valid { StatusCode::OK } else { StatusCode::BAD_REQUEST },
            "{output}: {}",
            String::from_utf8_lossy(&body)
        );
    }
}

#[tokio::test]
async fn google_mcp_captured_wrapper_cannot_bypass_call_or_error_linkage() {
    for fault in ["id", "name", "args", "role", "result-role", "error"] {
        let mut request = captured_result_request();
        match fault {
            "id" => request["request"]["contents"][2]["parts"][0]["functionResponse"]["id"] = json!("other"),
            "name" => request["request"]["contents"][2]["parts"][0]["functionResponse"]["name"] = json!("run_command"),
            "args" => {
                request["request"]["contents"][1]["parts"][0]["functionCall"]["args"]["Arguments"]["text"] =
                    json!("other")
            }
            "role" => request["request"]["contents"][1]["role"] = json!("user"),
            "result-role" => request["request"]["contents"][2]["role"] = json!("user"),
            "error" => {
                request["request"]["contents"][2]["parts"][0]["functionResponse"]["response"]["error"] = json!("failed")
            }
            _ => unreachable!(),
        }
        let (status, _, _) = routed(
            Method::POST,
            "/v1internal:streamGenerateContent",
            None,
            HeaderMap::new(),
            request,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{fault}");
    }
}

#[tokio::test]
async fn google_mcp_dispatch_accepts_the_reduced_original_native_request() {
    let request = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/protocols/google_code_assist/agy_1_1_3_lazy_mcp_request.json"
    ))
    .unwrap();
    let (status, _, body) = routed(
        Method::POST,
        "/v1internal:streamGenerateContent",
        None,
        HeaderMap::new(),
        request,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        events(&body)[0]["response"]["candidates"][0]["content"]["parts"][0]["functionCall"]["args"]["Arguments"],
        json!({"text":"72b8356f48864b1fb3fc64f5e7a8ac6f"})
    );
}

#[tokio::test]
async fn google_mcp_marker_in_tool_metadata_or_checkpoint_never_starts_proof() {
    for checkpoint in [false, true] {
        let mut request = payload();
        if checkpoint {
            request["requestType"] = json!("checkpoint");
        } else {
            request["request"]["contents"][0]["parts"][0]["text"] = json!("ordinary user prompt");
            request["request"]["tools"][0]["functionDeclarations"][0]["description"] =
                json!(format!("CAPSEM_MCP_PROOF={TOKEN}."));
        }
        let (status, _, body) = routed(
            Method::POST,
            "/v1internal:streamGenerateContent",
            None,
            HeaderMap::new(),
            request,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(!String::from_utf8_lossy(&body).contains("call_mcp_tool"));
    }
}

#[tokio::test]
async fn google_mcp_proof_uses_exact_captured_lazy_dispatch_schema() {
    let (status, _, body) = routed(
        Method::POST,
        "/v1internal:streamGenerateContent",
        None,
        HeaderMap::new(),
        payload(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let chunks = events(&body);
    let call = &chunks[0]["response"]["candidates"][0]["content"]["parts"][0]["functionCall"];
    assert_eq!(
        call,
        &json!({"name":"call_mcp_tool", "id":CALL_ID, "args":{
        "ServerName":"capsem","ToolName":"local__echo","Arguments":{"text":TOKEN},
        "toolSummary":"MCP echo proof","toolAction":"Calling echo"}})
    );
    assert!(!String::from_utf8_lossy(&body).contains("run_command"));
    assert!(!String::from_utf8_lossy(&body).contains("/root/agy-output.txt"));
}

#[tokio::test]
async fn google_mcp_proof_refuses_undeclared_or_misdeclared_dispatch() {
    for fault in ["name", "required", "type", "advertisement", "server", "tool", "token"] {
        let mut request = payload();
        let declaration = &mut request["request"]["tools"][0]["functionDeclarations"][0];
        match fault {
            "name" => declaration["name"] = json!("guessed_echo_alias"),
            "required" => declaration["parameters"]["required"] = json!(["ServerName", "ToolName"]),
            "type" => declaration["parameters"]["properties"]["ToolName"]["type"] = json!("NUMBER"),
            "advertisement" => request["request"]["systemInstruction"] = json!({}),
            "server" => {
                request["request"]["systemInstruction"]["parts"][0]["text"] =
                    json!("<mcp_servers>\n# other\nLazy:\nlocal__echo\n</mcp_servers>")
            }
            "tool" => {
                request["request"]["systemInstruction"]["parts"][0]["text"] =
                    json!("<mcp_servers>\n# capsem\nLazy:\nother__echo\n</mcp_servers>")
            }
            "token" => {
                request["request"]["contents"][0]["parts"][0]["text"] =
                    json!("<USER_REQUEST>\nCAPSEM_MCP_PROOF=bad.\n</USER_REQUEST>")
            }
            _ => unreachable!(),
        }
        let (status, _, body) = routed(
            Method::POST,
            "/v1internal:streamGenerateContent",
            None,
            HeaderMap::new(),
            request,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{fault}: {}",
            String::from_utf8_lossy(&body)
        );
    }
}

async fn with_result(fault: &str) -> (StatusCode, HeaderMap, Bytes) {
    let mut request = payload();
    let args = json!({"ServerName":"capsem","ToolName":"local__echo","Arguments":{"text":TOKEN},
        "toolSummary":"MCP echo proof","toolAction":"Calling echo"});
    let mut call = json!({"id":CALL_ID,"name":"call_mcp_tool","args":args});
    let mut result = json!({"id":CALL_ID,"name":"call_mcp_tool", "response":{
        "output":{"content":[{"type":"text","text":TOKEN}],"isError":false}}});
    match fault {
        "id" => result["id"] = json!("other_call"),
        "name" => result["name"] = json!("run_command"),
        "args" => call["args"]["ToolName"] = json!("other"),
        "error" => result["response"]["output"]["isError"] = json!(true),
        "error-with-output" => result["response"]["error"] = json!("permission denied"),
        "wrong-text" => result["response"]["output"]["content"][0]["text"] = json!("wrong"),
        "extra" => result["response"]["output"]["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"text","text":"extra"})),
        "unknown-envelope" => {
            result["response"]["output"] = json!(format!("Created At: timestamp\npermission denied; {TOKEN}"))
        }
        "string-json" => result["response"]["output"] = json!(result["response"]["output"].to_string()),
        "none" | "role" | "result-role" => {}
        _ => unreachable!(),
    }
    request["request"]["contents"].as_array_mut().unwrap().extend([
        json!({"role":"model","parts":[{"functionCall":call}]}),
        json!({"role":"user","parts":[{"functionResponse":result}]}),
    ]);
    if fault == "role" {
        request["request"]["contents"][1]["role"] = json!("user");
    }
    if fault == "result-role" {
        request["request"]["contents"][2]["role"] = json!("model");
    }
    routed(
        Method::POST,
        "/v1internal:streamGenerateContent",
        None,
        HeaderMap::new(),
        request,
    )
    .await
}

#[tokio::test]
async fn google_mcp_proof_never_finalizes_an_unrelated_failed_or_unknown_result() {
    for fault in [
        "id",
        "name",
        "args",
        "error",
        "error-with-output",
        "wrong-text",
        "extra",
        "unknown-envelope",
        "role",
        "result-role",
    ] {
        let (status, _, body) = with_result(fault).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{fault}: {}",
            String::from_utf8_lossy(&body)
        );
    }
}

#[tokio::test]
async fn google_mcp_proof_finishes_only_for_exact_typed_mcp_result_and_original_call() {
    // These typed MCP result forms are source controls, NOT an observed AGY
    // success envelope. Parent native capture remains the compatibility gate.
    for representation in ["none", "string-json"] {
        let (status, _, body) = with_result(representation).await;
        assert_eq!(status, StatusCode::OK);
        let chunks = events(&body);
        let response = &chunks[0]["response"];
        assert_eq!(response["candidates"][0]["content"]["parts"], json!([{"text":TOKEN}]));
        assert_eq!(response["candidates"][0]["finishReason"], "STOP");
    }
}

/// The reduced request AGY 1.6.3 sent after a successful echo.
fn captured_1_6_3_request() -> Value {
    serde_json::from_str(include_str!(
        "../../../../tests/fixtures/protocols/google_code_assist/agy_1_6_3_mcp_result_request.json"
    ))
    .unwrap()
}

async fn stream(request: Value) -> (StatusCode, Bytes) {
    let (status, _, body) = routed(
        Method::POST,
        "/v1internal:streamGenerateContent",
        None,
        HeaderMap::new(),
        request,
    )
    .await;
    (status, body)
}

#[tokio::test]
async fn google_mcp_calls_agy_1_6_3_with_only_the_arguments_it_declares() {
    let mut request = captured_1_6_3_request();
    request["request"]["contents"].as_array_mut().unwrap().truncate(1);
    let (status, body) = stream(request).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(
        events(&body)[0]["response"]["candidates"][0]["content"]["parts"][0]["functionCall"]["args"],
        json!({"ServerName":"capsem","ToolName":"local__echo",
            "Arguments":{"text":"3db44fd1fb994c56aa6819af770676b4"}})
    );
}

#[tokio::test]
async fn google_mcp_finishes_agy_1_6_3_only_on_the_bare_echoed_token() {
    let token = "3db44fd1fb994c56aa6819af770676b4";
    let (status, body) = stream(captured_1_6_3_request()).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(
        events(&body)[0]["response"]["candidates"][0]["content"]["parts"],
        json!([{"text":token}])
    );
    for output in [format!("{token}\n"), format!("denied; {token}"), String::new()] {
        let mut request = captured_1_6_3_request();
        request["request"]["contents"][2]["parts"][0]["functionResponse"]["response"]["output"] = json!(output);
        assert_eq!(stream(request).await.0, StatusCode::BAD_REQUEST, "{output:?}");
    }
    let mut request = captured_1_6_3_request();
    request["request"]["contents"][2]["parts"][0]["functionResponse"]["response"] = json!({"error": token});
    assert_eq!(stream(request).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn google_mcp_refuses_a_bare_token_from_a_client_that_wraps_its_results() {
    let mut request = captured_result_request();
    request["request"]["contents"][2]["parts"][0]["functionResponse"]["response"]["output"] =
        json!("049b8ed775cb49ad8627b8ed953dae39");
    assert_eq!(stream(request).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn google_mcp_refuses_a_dispatcher_declaring_only_one_label() {
    let mut request = payload();
    let schema = &mut request["request"]["tools"][0]["functionDeclarations"][0]["parameters"];
    schema["properties"].as_object_mut().unwrap().remove("toolAction");
    schema["required"] = json!(["ServerName", "ToolName", "Arguments", "toolSummary"]);
    assert_eq!(stream(request).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn google_command_call_sends_only_the_arguments_the_client_declares() {
    let args_of = |body: &[u8]| {
        let call = &events(body)[0]["response"]["candidates"][0]["content"]["parts"][0]["functionCall"];
        assert_eq!(call["name"], "run_command");
        let mut names: Vec<_> = call["args"].as_object().unwrap().keys().cloned().collect();
        names.sort();
        names
    };
    let mut request = captured_1_6_3_request();
    request["request"]["contents"] = json!([{"role":"user","parts":[{"text":
        "<USER_REQUEST>\nWrite uuid4 hex value 3db44fd1fb994c56aa6819af770676b4 to /workspace/a.txt.\n</USER_REQUEST>"}]}]);
    let (status, body) = stream(request.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(args_of(&body), ["CommandLine", "WaitMsBeforeAsync", "toolSummary"]);

    // AGY 1.1.3 declares the working directory and the action label too.
    let schema = &mut request["request"]["tools"][0]["functionDeclarations"][0]["parameters"];
    schema["properties"]["Cwd"] = json!({"type":"STRING"});
    schema["properties"]["toolAction"] = json!({"type":"STRING"});
    let (_, body) = stream(request).await;
    assert_eq!(
        args_of(&body),
        ["CommandLine", "Cwd", "WaitMsBeforeAsync", "toolAction", "toolSummary"]
    );
}

#[tokio::test]
async fn google_experiments_keep_the_customizations_newer_agy_puts_behind_flags() {
    let (status, _, body) = routed(
        Method::POST,
        "/v1internal:listExperiments",
        None,
        HeaderMap::new(),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let served: Value = serde_json::from_slice(&body).unwrap();
    for kind in ["agent", "hooks", "mcp", "plugin", "rule", "skill", "workflow"] {
        let name = format!("enable-customization-kind-{kind}");
        assert!(
            served["flags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|flag| flag["name"] == name.as_str() && flag["boolValue"] == true),
            "{name}"
        );
    }
}

#[tokio::test]
async fn google_mcp_finds_the_echo_tool_wherever_the_client_lists_it() {
    let listed = |tools: &str| {
        let mut request = captured_1_6_3_request();
        request["request"]["contents"].as_array_mut().unwrap().truncate(1);
        request["request"]["systemInstruction"]["parts"][0]["text"] =
            json!(format!("<mcp_servers>\n# capsem\n{tools}\n</mcp_servers>"));
        request
    };
    // AGY 1.6.3 sorts the tools by name.
    let sorted = listed("Lazy:\ncapsem__expose_port\nlocal__echo\nlocal__fetch_http");
    assert_eq!(stream(sorted).await.0, StatusCode::OK);
    for other in [
        "Lazy:\ncapsem__expose_port\nEager:\nlocal__echo",
        "Eager:\nlocal__echo\nLazy:\ncapsem__expose_port",
        "Lazy:\ncapsem__expose_port\n# other\nLazy:\nlocal__echo",
    ] {
        assert_eq!(stream(listed(other)).await.0, StatusCode::BAD_REQUEST, "{other}");
    }
}
