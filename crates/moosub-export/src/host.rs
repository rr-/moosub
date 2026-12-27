//! The documents' scripts for an export: moosub-lua's runner, trusting
//! what the user's trust file and `trust_all_scripts` say.

use moosub_core::document::Document;
use moosub_core::document::subtitle::SubtitleLine;
use moosub_core::export::ExportHost;
use moosub_core::includes::IncludeCache;
use moosub_core::scripting::{ScriptHost, ScriptsState, TrustStore, state};
use moosub_lua::{RunnerHost, ScriptEvent};

/// A [`RunnerHost`] that is an [`ExportHost`]: it says whether a document's
/// scripts are trusted and what went wrong in them.
#[derive(Debug)]
pub struct ExportRunner<'a> {
    host: RunnerHost<'a>,
    trust: &'a TrustStore,
}

impl<'a> ExportRunner<'a> {
    /// `host`, with the `trust` it was made with.
    pub fn new(host: RunnerHost<'a>, trust: &'a TrustStore) -> Self {
        Self { host, trust }
    }
}

impl ScriptHost for ExportRunner<'_> {
    fn expand(
        &mut self,
        owner: &Document,
        line: &SubtitleLine,
        language: &str,
    ) -> Vec<SubtitleLine> {
        self.host.expand(owner, line, language)
    }

    fn report(&mut self, message: &str) {
        self.host.report(message);
    }
}

impl ExportHost for ExportRunner<'_> {
    fn trusted(&self, document: &Document, trust_all: bool) -> bool {
        // a fresh cache: the check is made once, before the export
        let state = state(document, &mut IncludeCache::new(), self.trust, trust_all);
        state != ScriptsState::Untrusted
    }

    fn take_failures(&mut self) -> Vec<String> {
        self.host
            .take_events()
            .into_iter()
            .filter_map(|event| match event {
                ScriptEvent::Failed(message) => Some(message),
                ScriptEvent::Untrusted => None,
            })
            .collect()
    }
}
