//! Deterministic hash-based pseudo-embedding.
//!
//! This is the last resort in the embedding chain (see
//! `gr::embed`): a 256-dim token-hash vector, not a semantic
//! embedding. It lives in storage so retrieval evals can exercise the dense
//! code paths without network access or a Tauri AppHandle.

pub const LOCAL_EMBEDDING_MODEL: &str = "glasswork-local-lexical-v1";
const LOCAL_EMBEDDING_DIMENSIONS: usize = 256;

pub fn embed_texts(inputs: &[String]) -> Vec<Vec<f32>> {
    inputs.iter().map(|input| embed_text(input)).collect()
}

pub fn embed_text(input: &str) -> Vec<f32> {
    let mut vector = vec![0.0_f32; LOCAL_EMBEDDING_DIMENSIONS];
    for token in input
        .split(|ch: char| !ch.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|token| token.len() > 1)
    {
        let index = (stable_token_hash(&token) as usize) % LOCAL_EMBEDDING_DIMENSIONS;
        vector[index] += 1.0;
    }
    let norm = vector
        .iter()
        .map(|value| (*value as f64) * (*value as f64))
        .sum::<f64>()
        .sqrt();
    if norm > 0.0 {
        for value in vector.iter_mut() {
            *value = (*value as f64 / norm) as f32;
        }
    }
    vector
}

fn stable_token_hash(token: &str) -> u64 {
    let mut hash = 14_695_981_039_346_656_037_u64;
    for byte in token.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(1_099_511_628_211);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_embeddings_are_stable_and_normalized() {
        let first = embed_text("Revenue grew in North America.");
        let second = embed_text("Revenue grew in North America.");
        assert_eq!(first, second);
        assert_eq!(first.len(), LOCAL_EMBEDDING_DIMENSIONS);
        let norm = first
            .iter()
            .map(|value| (*value as f64) * (*value as f64))
            .sum::<f64>()
            .sqrt();
        assert!((norm - 1.0).abs() < 0.0001);
    }

    #[test]
    fn different_texts_embed_differently() {
        assert_ne!(
            embed_text("Revenue grew in North America."),
            embed_text("Padel courts filled every weekday evening.")
        );
    }
}
