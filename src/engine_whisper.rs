use std::time::Duration;

use modular_agent_core::{Error, ModularAgent, Resource, ResourceOptions, Result};
use tokio::runtime::Handle;
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

use crate::transcriber::Transcriber;

/// How long a loaded model outlives its last user. Loading takes seconds, so
/// a patch stopped and started again should find the model still there.
const MODEL_IDLE: Duration = Duration::from_secs(300);

fn load_whisper_context(model_path: &str) -> Result<WhisperContext> {
    let params = WhisperContextParameters::default();
    log::info!(
        "Loading Whisper model '{}' (GPU: {})",
        model_path,
        cfg!(feature = "_gpu")
    );
    WhisperContext::new_with_params(model_path, params).map_err(|e| {
        Error::IoError(format!(
            "Failed to load Whisper model '{}': {}",
            model_path, e
        ))
    })
}

pub(crate) struct WhisperTranscriber {
    state: WhisperState,
    n_threads: i32,
    // Held so that the model counts as in use for as long as the state lives.
    _context: Resource<WhisperContext>,
}

impl WhisperTranscriber {
    /// Takes the model at `model_path`, shared by the modules that use it and
    /// loaded on first use. Called from the inference thread, which is not a
    /// runtime thread, so loading inside `block_on` holds up no task.
    pub(crate) fn new(
        ma: &ModularAgent,
        runtime: &Handle,
        model_path: &str,
        n_threads: i32,
    ) -> Result<Self> {
        let context = runtime.block_on(ma.resource_with(
            model_path.to_string(),
            ResourceOptions::new().idle(MODEL_IDLE),
            || async { load_whisper_context(model_path) },
        ))?;
        let state = context
            .create_state()
            .map_err(|e| Error::IoError(format!("Failed to create whisper state: {}", e)))?;
        Ok(Self {
            state,
            n_threads,
            _context: context,
        })
    }
}

impl Transcriber for WhisperTranscriber {
    fn transcribe(&mut self, samples_16k: &[f32], language: &str) -> Result<String> {
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some(language));
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_single_segment(true);
        params.set_no_context(true);
        params.set_n_threads(self.n_threads);

        self.state
            .full(params, samples_16k)
            .map_err(|e| Error::IoError(format!("Whisper inference failed: {}", e)))?;

        let n_segments = self.state.full_n_segments();
        let mut text = String::new();
        for i in 0..n_segments {
            if let Some(segment) = self.state.get_segment(i)
                && let Ok(s) = segment.to_str_lossy()
            {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    text.push_str(trimmed);
                }
            }
        }
        Ok(text)
    }
}
