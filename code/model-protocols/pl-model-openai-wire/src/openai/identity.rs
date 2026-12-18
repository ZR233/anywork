//! OpenAI Responses 工具身份的唯一归一化规则。

use crate::{completion::ToolCall, protocol::WireApi};

/// Pi stores Responses identities as `call_id|item_id`; our receipts store them separately.
/// Never reuse a foreign item id as an OpenAI reasoning-paired output item.
pub(crate) fn foreign_call_id(target: WireApi, source: WireApi, call: &ToolCall) -> String {
    let sanitize = |text: &str| {
        text.encode_utf16()
            .map(|unit| match char::from_u32(u32::from(unit)) {
                Some(c) if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') => c,
                _ => '_',
            })
            .collect::<String>()
    };
    let id = sanitize(&call.call_id);
    if target == WireApi::Responses {
        return id[..id.len().min(64)].trim_end_matches('_').to_owned();
    }
    if source != WireApi::Responses {
        return id[..id.len().min(40)].to_owned();
    }
    let combined = format!("{id}_{}", sanitize(&call.id));
    if combined.len() <= 40 {
        return combined;
    }
    let hash = short_hash(&format!("{}|{}", call.call_id, call.id));
    let hash = &hash[..hash.len().min(8)];
    format!("{}_{hash}", &id[..id.len().min(39 - hash.len())])
}

// Pi ef8965a packages/ai/src/utils/hash.ts: identical UTF-16, uint32 and base-36 semantics.
fn short_hash(text: &str) -> String {
    fn base36(mut n: u32) -> String {
        let mut digits = Vec::new();
        loop {
            digits.push(char::from_digit(n % 36, 36).expect("base-36 digit"));
            n /= 36;
            if n == 0 {
                return digits.into_iter().rev().collect();
            }
        }
    }
    let mut a = 0xdead_beef_u32;
    let mut b = 0x41c6_ce57_u32;
    for unit in text.encode_utf16() {
        a = (a ^ u32::from(unit)).wrapping_mul(2_654_435_761);
        b = (b ^ u32::from(unit)).wrapping_mul(1_597_334_677);
    }
    let mix = |x: u32, y: u32| {
        (x ^ (x >> 16)).wrapping_mul(2_246_822_507) ^ (y ^ (y >> 13)).wrapping_mul(3_266_489_909)
    };
    a = mix(a, b);
    b = mix(b, a);
    base36(b) + &base36(a)
}

/// 把 envelope 提取出的 Responses item/call identity 归一化为必填值。
///
/// late `call_id` 到达前以 `item_id` 确定性填充；两者都缺失时保留空值，
/// 由 canonical accumulator 以协议错误拒绝。
pub(super) fn responses_tool_identity(
    item_id: Option<&str>,
    call_id: Option<&str>,
    kind: &str,
) -> (String, String) {
    let item_id = item_id
        .filter(|item_id| !item_id.is_empty())
        .or_else(|| call_id.filter(|call_id| !call_id.is_empty()))
        .unwrap_or_default()
        .to_string();
    let call_id = call_id
        .filter(|call_id| !call_id.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            tracing::trace!(
                item_id = %item_id,
                kind,
                "responses tool item missing call_id; assigning item id"
            );
            item_id.clone()
        });
    (item_id, call_id)
}
