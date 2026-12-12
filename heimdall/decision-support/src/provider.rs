//! The inference seam. [`OptionProvider`] abstracts "send the assembled A.8 prompt
//! to Mimir, get back its JSON option set". Production bridges to the model server
//! over PQ-mTLS (FR-MI-8); tests and Evals use a deterministic [`MockOptionProvider`].
//! Keeping Heimdall on this trait (not a hard Mimir dependency) is what makes
//! decision support optional — with no provider, fusion/classification/sync are
//! untouched. [FR-H-4] [DD-6]

use crate::error::DecisionError;
use crate::prompt::AssembledPrompt;

/// What served a completion: the model artefact and the sequence of the call in the
/// inference plane's own ledger, so an option set can be traced to the model and the
/// audited call that produced it. [RF-CA-10]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelTrace {
    /// The served model's artefact id.
    pub model_id: String,
    /// The audit sequence the inference plane recorded the call at.
    pub audit_seq: u64,
}

/// Turns an assembled A.8 prompt into a raw model JSON option set.
pub trait OptionProvider {
    /// Produce the model's raw JSON completion for `prompt`, or fail closed.
    fn generate(&self, prompt: &AssembledPrompt) -> Result<String, DecisionError>;

    /// [`OptionProvider::generate`], with what served it when the provider knows. A
    /// provider that does not, such as the mock, says `None`.
    fn generate_traced(
        &self,
        prompt: &AssembledPrompt,
    ) -> Result<(String, Option<ModelTrace>), DecisionError> {
        self.generate(prompt).map(|text| (text, None))
    }
}

/// A deterministic provider returning a fixed JSON response — the Mimir stand-in for
/// tests and Evals.
pub struct MockOptionProvider {
    response: String,
}

impl MockOptionProvider {
    /// A provider that always returns `response`.
    pub fn new(response: impl Into<String>) -> Self {
        Self {
            response: response.into(),
        }
    }
}

impl OptionProvider for MockOptionProvider {
    fn generate(&self, _prompt: &AssembledPrompt) -> Result<String, DecisionError> {
        Ok(self.response.clone())
    }
}

/// A provider whose model call always fails — proves the adapter fails closed when
/// Mimir is unreachable (rather than fabricating options). Decision support is then
/// simply unavailable; the rest of Heimdall keeps running. [AC-H-6]
pub struct UnavailableOptionProvider;

impl OptionProvider for UnavailableOptionProvider {
    fn generate(&self, _prompt: &AssembledPrompt) -> Result<String, DecisionError> {
        Err(DecisionError::Infer("model server unreachable".into()))
    }
}
