// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/ubel_stratum_lsp.md, section "server.rs"
// ============================================================================
// crates/lsp/src/server.rs
//! The tower-lsp `Backend`.
//!
//! Every open, change and close checks the programs of all open documents
//! again (`project.rs`) and publishes what differs from the last time.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use dashmap::DashMap;
use tokio::sync::Mutex;
use tower_lsp::jsonrpc::Result as LspResult;
use tower_lsp::lsp_types::*;
use tower_lsp::{Client, LanguageServer};

use crate::capabilities::server_capabilities;
use crate::document::Document;
use crate::project;

/// What was last published for a file.
#[derive(PartialEq)]
struct Sent {
    diagnostics: Vec<Diagnostic>,
    /// The version of the document, when the file was open.
    version:     Option<i32>,
}

pub struct Backend {
    client:    Client,
    documents: Arc<DashMap<Url, Document>>,
    /// The directories the editor has open.
    folders:   RwLock<Vec<PathBuf>>,
    /// Counts the changes to `documents`, to drop a check that a newer change
    /// has overtaken.
    revision:  AtomicU64,
    /// Every file the editor has been told about and not yet cleared.
    sent:      Mutex<HashMap<Url, Sent>>,
}

impl Backend {
    pub fn new(client: Client) -> Self {
        Backend {
            client,
            documents: Arc::new(DashMap::new()),
            folders:   RwLock::new(Vec::new()),
            revision:  AtomicU64::new(0),
            sent:      Mutex::new(HashMap::new()),
        }
    }

    /// Note that `documents` changed. Call after the change, never before it.
    fn changed(&self) {
        self.revision.fetch_add(1, Ordering::SeqCst);
    }

    /// Check the open documents and publish what changed, unless a newer change
    /// arrived while the check ran, in which case that change's own check
    /// publishes instead.
    async fn refresh(&self) {
        let revision = self.revision.load(Ordering::SeqCst);
        let documents: Vec<Document> = self.documents.iter().map(|d| d.value().clone()).collect();
        let folders = self.folders.read().map(|f| f.clone()).unwrap_or_default();
        let versions: HashMap<Url, i32> =
            documents.iter().map(|d| (d.uri.clone(), d.version)).collect();

        let check = move || project::analyze_workspace(&documents, &folders);
        let mut report = match tokio::task::spawn_blocking(check).await {
            Ok(report) => report,
            Err(e) => {
                tracing::error!("analysis task failed: {e}");
                return;
            }
        };

        // Held while publishing, so that two checks cannot interleave.
        let mut sent = self.sent.lock().await;
        if self.revision.load(Ordering::SeqCst) != revision {
            tracing::debug!("dropping stale analysis (revision {revision})");
            return;
        }

        // An open file is told about even when it is clean. Any other file is
        // told about only while there is something wrong in it.
        for uri in versions.keys() {
            report.entry(uri.clone()).or_default();
        }
        report.retain(|uri, list| !list.is_empty() || versions.contains_key(uri));

        let gone: Vec<Url> = sent.keys().filter(|uri| !report.contains_key(uri)).cloned().collect();
        for uri in gone {
            sent.remove(&uri);
            self.client.publish_diagnostics(uri, Vec::new(), None).await;
        }
        for (uri, diagnostics) in report {
            let next = Sent { version: versions.get(&uri).copied(), diagnostics };
            if sent.get(&uri) == Some(&next) {
                continue;
            }
            self.client.publish_diagnostics(uri.clone(), next.diagnostics.clone(), next.version).await;
            sent.insert(uri, next);
        }
    }
}

#[tower_lsp::async_trait]
impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> LspResult<InitializeResult> {
        #[allow(deprecated)]
        let folders: Vec<PathBuf> = match params.workspace_folders {
            Some(folders) => folders.iter().filter_map(|f| f.uri.to_file_path().ok()).collect(),
            None => params.root_uri.iter().filter_map(|u| u.to_file_path().ok()).collect(),
        };
        if let Ok(mut held) = self.folders.write() {
            *held = folders;
        }
        Ok(InitializeResult {
            capabilities: server_capabilities(),
            server_info: Some(ServerInfo {
                name:    "ubel-lsp".to_string(),
                version: Some(env!("CARGO_PKG_VERSION").to_string()),
            }),
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        self.client.log_message(MessageType::INFO, "ubel-lsp ready").await;
    }

    async fn shutdown(&self) -> LspResult<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let doc = params.text_document;
        // A file that is opened again is published again, whatever its version.
        if let Some(sent) = self.sent.lock().await.get_mut(&doc.uri) {
            sent.version = None;
        }
        self.documents.insert(doc.uri.clone(), Document::new(doc.uri, doc.text, doc.version));
        self.changed();
        self.refresh().await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        // Full-document sync: the last change event carries the whole text.
        let Some(change) = params.content_changes.into_iter().last() else { return };
        let uri     = params.text_document.uri;
        let version = params.text_document.version;
        self.documents.insert(uri.clone(), Document::new(uri, change.text, version));
        self.changed();
        self.refresh().await;
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        self.documents.remove(&params.text_document.uri);
        self.changed();
        self.refresh().await;
    }
}
