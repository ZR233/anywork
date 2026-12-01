//! 按旧提供者协议发现引用，读取字节仍由宿主的资源入口拥有。

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use pl_core::context::{OpaquePayload, ResourceAccess, ResourceReference};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct Assets(BTreeMap<String, ResourceReference>);

impl Assets {
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn observe(&mut self, value: &Value) -> Result<()> {
        match value {
            Value::Object(object) => {
                if object.get("kind").and_then(Value::as_str) == Some("resource") {
                    let reference = object.get("reference").context("资源块缺少引用")?;
                    self.retain(serde_json::from_value(reference.clone())?)?;
                } else if object.contains_key("contentDigest")
                    && object.contains_key("byteLen")
                    && object.contains_key("mediaType")
                {
                    self.retain(serde_json::from_value(value.clone())?)?;
                } else if object.get("format").and_then(Value::as_str)
                    == Some("pl.model.attachment")
                {
                    let payload = serde_json::from_value::<OpaquePayload>(value.clone())?;
                    let attachment = pl_model::runtime::decode_attachment(&payload)?
                        .context("旧模型附件缺少资源")?;
                    self.retain(attachment.reference)?;
                }
                for child in object.values() {
                    self.observe(child)?;
                }
            }
            Value::Array(values) => {
                for child in values {
                    self.observe(child)?;
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
        Ok(())
    }

    fn retain(&mut self, reference: ResourceReference) -> Result<()> {
        reference.validate()?;
        if let Some(saved) = self.0.get(reference.id()) {
            ensure!(
                saved.content_digest() == reference.content_digest()
                    && saved.byte_len() == reference.byte_len(),
                "旧资源身份 {} 对应多份字节",
                reference.id()
            );
        } else {
            self.0.insert(reference.id().into(), reference);
        }
        Ok(())
    }

    pub(super) async fn verify(&self, access: Option<&ResourceAccess>) -> Result<()> {
        for reference in self.0.values() {
            access
                .context("旧会话引用了外置资源，必须提供只读资源入口")?
                .read(reference, CancellationToken::new())
                .await
                .with_context(|| format!("校验旧会话资源 {}", reference.id()))?;
        }
        Ok(())
    }
}
