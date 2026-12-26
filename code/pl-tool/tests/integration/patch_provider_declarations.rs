use pl_model::{
    completion::{
        CompletionRequest, Message, MessageContent, MessageRole, ToolCallPolicy,
        tool_definition_to_spec,
    },
    config::builtin_account_catalog,
    model::{CatalogModel, ModelTransportProfile},
    protocol::{ApplyPatchToolType, providers},
    runtime::{ModelInvocationContext, new_with_account_id},
};
use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
use pl_tool::workspace_file::WorkspaceFileToolKind;
use serde_json::{Value, json};

#[tokio::test]
async fn production_patch_declaration_reaches_responses_as_freeform_and_glm_as_function()
-> anyhow::Result<()> {
    let prompt = "Edit a file on the host";
    let mut openai = CatalogModel::compatible("freeform-fixture");
    openai
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    openai.spec.capabilities.tools.custom_tools = true;
    openai.spec.capabilities.tools.freeform_tools = true;
    let glm = builtin_account_catalog()?
        .templates
        .into_iter()
        .find(|template| template.id.as_str() == "zhipu-coding-plan")
        .expect("coding plan account preset")
        .account
        .effective_models(None)?
        .into_iter()
        .find(|model| model.spec.metadata.model_id == "glm-5.3-flash")
        .expect("coding plan GLM model");
    let declaration = WorkspaceFileToolKind::ApplyPatch.definition();
    for (model, native) in [(openai, true), (glm, false)] {
        let fixture = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            prompt,
            0,
            Reply::Sse(responses_text(
                "ready",
                "patch-declaration",
                &model.spec.metadata.model_id,
            )),
        )])
        .await?;
        let mut endpoint = if native {
            let mut endpoint = providers::openai::endpoint(Some(fixture.base_url()));
            endpoint.apply_patch_tool_type = Some(ApplyPatchToolType::Freeform);
            endpoint
        } else {
            providers::glm::coding_plan_endpoint(Some(fixture.base_url()))
        };
        endpoint.bearer_token = Some("local-fixture".into());
        let runtime = new_with_account_id("patch-declaration", endpoint, model)?;
        runtime
            .complete(
                CompletionRequest::builder()
                    .messages(vec![Message {
                        role: MessageRole::User,
                        content: MessageContent::text(prompt),
                        presentation: Default::default(),
                        reasoning_content: None,
                        tool_calls: None,
                        tool_result: None,
                        metadata: Default::default(),
                    }])
                    .tools(vec![tool_definition_to_spec(
                        &declaration,
                        ToolCallPolicy::DirectOnly,
                    )])
                    .build(),
                ModelInvocationContext::new(Default::default()),
            )
            .await?;
        let requests = fixture.finish().await?;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, "/v1/responses");
        let tool = &requests[0].body["tools"][0];
        assert_eq!(tool["name"], "apply_patch");
        if native {
            assert_eq!(tool["type"], "custom");
            assert!(
                tool["description"]
                    .as_str()
                    .unwrap()
                    .contains("*** Domain: <domain>")
            );
            assert_eq!(tool["format"]["type"], "grammar");
            assert_eq!(tool["format"]["syntax"], "lark");
            let grammar = tool["format"]["definition"].as_str().unwrap();
            assert!(grammar.contains("begin_patch domain_header?"));
            assert!(grammar.contains("\"*** Domain: \""));
        } else {
            assert_eq!(tool["type"], "function");
            let params = &tool["parameters"];
            assert_eq!(params["required"], json!(["input"]));
            assert_eq!(params["properties"].as_object().unwrap().len(), 1);
            assert_eq!(params["properties"]["input"]["type"], "string");
            let description = params["properties"]["input"]["description"]
                .as_str()
                .unwrap();
            assert!(description.contains("*** Domain: <domain>"));
            let examples: Vec<Value> = description
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect();
            assert_eq!(
                examples,
                [json!({
                    "input": "*** Begin Patch\n*** Domain: host\n*** Add File: temp/probe.txt\n+ready\n*** End Patch"
                })]
            );
            let (domain, patch) =
                pl_patch::split_patch_domain(examples[0]["input"].as_str().unwrap())?;
            assert_eq!(domain.as_deref(), Some("host"));
            assert_eq!(pl_patch::affected_paths(&patch)?[0].path, "temp/probe.txt");
        }
    }
    Ok(())
}
