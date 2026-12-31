use pl_provider_fixture::{FixtureServer, GUI_FILES_PROMPT, GUI_PROMPT, gui_script};
use reqwest::StatusCode;
use serde_json::json;

#[tokio::test]
async fn gui_files_continuation_accepts_the_completed_tool_result() {
    let fixture = FixtureServer::start(gui_script()).await.unwrap();
    let client = reqwest::Client::new();
    for prompt in [GUI_PROMPT, GUI_FILES_PROMPT] {
        let response = client
            .post(format!("{}/responses", fixture.base_url()))
            .json(&json!({
                "stream": true,
                "input": [{"role": "user", "content": prompt}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.text().await.unwrap();
        if prompt == GUI_FILES_PROMPT {
            assert!(body.contains("design/prototypes/index.html"));
        }
    }
    let response = client
        .post(format!("{}/responses", fixture.base_url()))
        .json(&json!({
            "stream": true,
            "input": [
                {"role": "user", "content": GUI_FILES_PROMPT},
                {"type":"function_call","call_id":"file-display-call","name":"run_code","arguments":"{}"},
                {"type":"function_call_output","call_id":"file-display-call","output":json!({"id":"opaque-file-task","status":"running"}).to_string()},
                {"role":"user","content":[
                    {"type":"input_text","text":json!({"event":"task_completed","id":"opaque-file-task","kind":"program","status":"succeeded"}).to_string()},
                    {"type":"input_text","text":json!({
                        "caption":"设计说明、界面素材与项目配置",
                        "files":[
                            {"status":"ready"},
                            {"status":"ready"},
                            {"status":"deferred","filename":"index.html"},
                            {"status":"deferred","filename":"Cargo.toml"},
                            {"status":"deferred","filename":"CMakeLists.txt"}
                        ]
                    }).to_string()}
                ]}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response
            .text()
            .await
            .unwrap()
            .contains("file-display-answer")
    );
    assert_eq!(fixture.finish().await.unwrap().len(), 3);
}
