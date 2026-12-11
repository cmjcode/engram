//! Provider tiruan untuk uji dan mode offline.

use async_trait::async_trait;

use crate::{ChatRequest, Embedder, LlmError, LlmProvider, Result};

type Handler = dyn Fn(&ChatRequest) -> Result<String> + Send + Sync;

/// LLM yang jawabannya ditentukan closure, biasanya bercabang pada `req.task`.
pub struct ScriptedLlm {
    handler: Box<Handler>,
}

impl ScriptedLlm {
    pub fn new(f: impl Fn(&ChatRequest) -> Result<String> + Send + Sync + 'static) -> Self {
        Self { handler: Box::new(f) }
    }
}

#[async_trait]
impl LlmProvider for ScriptedLlm {
    async fn chat(&self, req: ChatRequest) -> Result<String> {
        (self.handler)(&req)
    }
    fn describe(&self) -> String {
        "scripted".into()
    }
}

/// Embedder yang selalu gagal (layanan embedding mati atau timeout), untuk menguji jalur
/// degradasi pemanggil.
pub struct FailingEmbedder {
    pub dim: usize,
}

#[async_trait]
impl Embedder for FailingEmbedder {
    async fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Err(LlmError::Other("layanan embedding tidak tersedia".into()))
    }
    fn dimension(&self) -> usize {
        self.dim
    }
}

/// Isi pesan user terakhir (utilitas untuk handler tiruan).
pub fn last_user(req: &ChatRequest) -> &str {
    req.messages.iter().rev().find(|m| m.role == "user").map(|m| m.content.as_str()).unwrap_or("")
}
