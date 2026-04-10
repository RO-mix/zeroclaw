//! JSON structured output with parse retries (Universal AI Stack P0).
//!
//! Uses `schemars` to embed a JSON Schema hint in the system prompt and
//! `serde_json` to validate the model response.

use crate::providers::traits::Provider;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;

/// Extract the first balanced JSON object substring from free-form text.
pub fn extract_json_object(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let mut depth = 0_i32;
    for (i, ch) in text[start..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..=start + i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Ask the model for JSON matching `T`'s schema, with bounded parse retries.
///
/// On failure, the previous parse error is appended so the model can self-correct.
pub async fn complete_json<P, T>(
    provider: &P,
    model: &str,
    temperature: f64,
    system_instructions: &str,
    user_payload: &str,
    max_retries: u32,
) -> anyhow::Result<T>
where
    P: Provider + ?Sized,
    T: DeserializeOwned + JsonSchema,
{
    let schema = serde_json::to_string_pretty(&schemars::schema_for!(T))
        .map_err(|e| anyhow::anyhow!("schema serialization: {e}"))?;

    let system_prompt = format!(
        "{system_instructions}\n\nRespond with a single JSON object matching this JSON Schema:\n{schema}"
    );

    let mut last_err = String::new();

    for attempt in 0..max_retries {
        let user = if attempt == 0 {
            user_payload.to_string()
        } else {
            format!(
                "{user_payload}\n\nPrevious JSON was invalid: {last_err}\nReply again with one valid JSON object only."
            )
        };

        let text = provider
            .chat_with_system(Some(&system_prompt), &user, model, temperature)
            .await?;

        let json_slice = extract_json_object(&text).ok_or_else(|| {
            anyhow::anyhow!(
                "model output contained no JSON object (attempt {})",
                attempt + 1
            )
        })?;

        match serde_json::from_str::<T>(json_slice) {
            Ok(v) => return Ok(v),
            Err(e) => {
                last_err = e.to_string();
                if attempt + 1 >= max_retries {
                    anyhow::bail!("JSON parse failed after {max_retries} attempt(s): {last_err}");
                }
            }
        }
    }

    anyhow::bail!("exhausted retries without success")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_json_object_finds_first_object() {
        let s = r#"Here is data: {"a":1,"b":"x"}"#;
        let j = extract_json_object(s).unwrap();
        assert_eq!(j, r#"{"a":1,"b":"x"}"#);
    }

    #[test]
    fn extract_json_object_none_when_missing() {
        assert!(extract_json_object("no braces").is_none());
    }
}
