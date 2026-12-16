use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::error::Error;
use std::hash::{Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use chisel::Source;
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, DidSaveTextDocument,
    Notification as _, PublishDiagnostics,
};
use lsp_types::request::{
    Completion, DocumentSymbolRequest, GotoDefinition, GotoTypeDefinition, HoverRequest,
    PrepareRenameRequest, References, Rename, Request as _, Shutdown,
};
use lsp_types::{
    CompletionOptions, CompletionResponse, DocumentSymbol, DocumentSymbolResponse,
    GotoDefinitionResponse, Hover, HoverContents, HoverProviderCapability, InitializeParams,
    Location, MarkupContent, MarkupKind, OneOf, PublishDiagnosticsParams, ServerCapabilities,
    SymbolKind, TextDocumentSyncCapability, TextDocumentSyncKind, TextDocumentSyncOptions,
    TextDocumentSyncSaveOptions, Url,
};

use crate::analysis::{self, FileData, SymKind, Target};
use crate::completion;
use crate::convert::{FileInfo, convert_diagnostics};

type Res<T> = Result<T, Box<dyn Error + Sync + Send>>;

pub fn capabilities() -> ServerCapabilities {
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Options(
            TextDocumentSyncOptions {
                open_close: Some(true),
                change: Some(TextDocumentSyncKind::FULL),
                save: Some(TextDocumentSyncSaveOptions::Supported(true)),
                ..Default::default()
            },
        )),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        type_definition_provider: Some(lsp_types::TypeDefinitionProviderCapability::Simple(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        references_provider: Some(OneOf::Left(true)),
        rename_provider: Some(OneOf::Right(lsp_types::RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: Default::default(),
        })),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some(vec!["$".into(), "@".into(), ".".into(), ":".into()]),
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub fn run() -> Res<()> {
    let (conn, io) = Connection::stdio();
    let (id, params) = conn.initialize_start()?;
    let _params: InitializeParams = serde_json::from_value(params)?;
    conn.initialize_finish(
        id,
        serde_json::json!({
            "capabilities": capabilities(),
            "serverInfo": { "name": "oak-lsp", "version": env!("CARGO_PKG_VERSION") },
        }),
    )?;
    let mut s = Server::new(conn);
    s.main_loop()?;
    // the reader thread blocks on stdin until the client closes it; the
    // shutdown/exit handshake is already complete, so don't wait for that
    drop(s);
    drop(io);
    std::process::exit(0)
}

/// The text of a file, shared, with a hash of it that keys the caches.
#[derive(Clone)]
struct Text {
    text: Rc<str>,
    hash: u64,
}

impl Text {
    fn new(text: impl Into<Rc<str>>) -> Text {
        let text = text.into();
        let mut h = std::hash::DefaultHasher::new();
        text.hash(&mut h);
        Text {
            hash: h.finish(),
            text,
        }
    }
}

impl std::ops::Deref for Text {
    type Target = str;
    fn deref(&self) -> &str {
        &self.text
    }
}

/// An open document: its text and the version the client gave it.
struct Doc {
    text: Text,
    version: Option<i32>,
}

/// When a file on disk was last read: its modification time and length.
type Stamp = (Option<SystemTime>, u64);

/// How many parses of one file are kept (for different texts or imports).
const PARSES_PER_FILE: usize = 4;

/// The URI of the declarations `// oak: embed` lines stand for. It is not a
/// file: nothing navigates or renames into it.
const EMBED_SCHEME: &str = "oak-embed";

fn embed_uri() -> Url {
    Url::parse(&format!("{EMBED_SCHEME}:///embeds.oak")).unwrap()
}

/// What a file sees besides its own declarations, from its location and its
/// header (see [`oakc::header`]).
#[derive(Default)]
struct Scope {
    /// the implicit `core.oak`, unless the file is it
    core: Option<(Url, Text)>,
    /// the files of its `// oak: import` lines
    imports: Vec<(Url, Text)>,
    /// the names of its `// oak: embed` lines, with their lines
    embeds: Vec<(String, u32)>,
    /// header problems: a missing import, a malformed directive, no core
    problems: Vec<lsp_types::Diagnostic>,
}

impl Scope {
    /// core, then the imports
    fn sources(&self) -> impl Iterator<Item = &(Url, Text)> {
        self.core.iter().chain(&self.imports)
    }

    /// Stand-ins for the declarations `oakc --embed` adds, if there are
    /// embeds. Their sizes are only known when the build embeds the bytes.
    fn embed_text(&self) -> Option<String> {
        if self.embeds.is_empty() {
            return None;
        }
        let names: Vec<(&str, usize)> = self.embeds.iter().map(|(n, _)| (n.as_str(), 1)).collect();
        Some(
            oakc::embed_decls(&names, true)
                .lines()
                .map(|l| {
                    format!(
                        "/// declared by `oakc --embed NAME=FILE` (a `// oak: embed` line); \
                         the size is set by the build\n{l}\n"
                    )
                })
                .collect(),
        )
    }
}

/// Documents whose diagnostics are due, gathered over a batch of messages.
#[derive(Default)]
struct Dirty {
    /// every open document (core or an import changed)
    all: bool,
    uris: BTreeSet<Url>,
    /// closed: their diagnostics are cleared
    closed: Vec<Url>,
}

/// `path` as one key for one file, whatever way it is spelled.
fn path_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn is_core(uri: &Url) -> bool {
    uri.to_file_path()
        .is_ok_and(|p| p.file_name().is_some_and(|n| n == oakc::CORE))
}

/// The range of the 0-based `line` of `text`.
fn line_range(text: &str, line: usize) -> lsp_types::Range {
    let len = text
        .lines()
        .nth(line)
        .map_or(0, |l| l.encode_utf16().count());
    let line = line as u32;
    lsp_types::Range::new(
        lsp_types::Position::new(line, 0),
        lsp_types::Position::new(line, len as u32),
    )
}

fn problem(
    range: lsp_types::Range,
    severity: lsp_types::DiagnosticSeverity,
    message: String,
) -> lsp_types::Diagnostic {
    lsp_types::Diagnostic {
        range,
        severity: Some(severity),
        source: Some("oak-lsp".into()),
        message,
        ..Default::default()
    }
}

fn json<T: serde::Serialize>(v: T) -> serde_json::Value {
    serde_json::to_value(v).unwrap_or(serde_json::Value::Null)
}

/// A request failed: the error code and message of the response.
type Failure = (ErrorCode, String);

struct Server {
    conn: Connection,
    /// open documents, by URI
    docs: HashMap<Url, Doc>,
    /// files read from disk, with when they were read
    disk: RefCell<HashMap<PathBuf, (Stamp, Text)>>,
    /// parsed files, most recent first, by a key of their text and of what
    /// they import (see [`Server::parse`])
    parsed: RefCell<HashMap<Url, Vec<(u64, FileData)>>>,
}

impl Server {
    fn new(conn: Connection) -> Self {
        Server {
            conn,
            docs: HashMap::new(),
            disk: RefCell::default(),
            parsed: RefCell::default(),
        }
    }

    fn main_loop(&mut self) -> Res<()> {
        while let Ok(first) = self.conn.receiver.recv() {
            // take everything already queued: a burst of changes is compiled
            // once, and queued requests are answered before compiling. Stop
            // at a shutdown, whose `exit` `handle_shutdown` waits for.
            let mut batch = vec![first];
            while !matches!(batch.last(), Some(Message::Request(r)) if r.method == Shutdown::METHOD)
            {
                match self.conn.receiver.try_recv() {
                    Ok(m) => batch.push(m),
                    Err(_) => break,
                }
            }
            let mut dirty = Dirty::default();
            for msg in batch {
                match msg {
                    Message::Request(req) => {
                        if self.conn.handle_shutdown(&req)? {
                            return Ok(());
                        }
                        self.request(req)?;
                    }
                    Message::Notification(n) => self.notification(n, &mut dirty),
                    Message::Response(_) => {}
                }
            }
            self.publish_dirty(dirty)?;
        }
        Ok(())
    }

    /// Apply a notification. A malformed one is logged and skipped.
    fn notification(&mut self, n: Notification, dirty: &mut Dirty) {
        let method = n.method.clone();
        if let Err(e) = self.apply(n, dirty) {
            eprintln!("oak-lsp: skipping a malformed `{method}` notification: {e}");
        }
    }

    fn apply(&mut self, n: Notification, dirty: &mut Dirty) -> Result<(), serde_json::Error> {
        match n.method.as_str() {
            DidOpenTextDocument::METHOD => {
                let p: lsp_types::DidOpenTextDocumentParams = serde_json::from_value(n.params)?;
                let uri = p.text_document.uri;
                let before = self.related(&uri);
                let doc = Doc {
                    text: Text::new(p.text_document.text),
                    version: Some(p.text_document.version),
                };
                self.docs.insert(uri.clone(), doc);
                self.forget(&uri);
                self.touch(uri, before, dirty);
            }
            DidChangeTextDocument::METHOD => {
                let p: lsp_types::DidChangeTextDocumentParams = serde_json::from_value(n.params)?;
                // full sync: the last change carries the whole text. A
                // document that was never opened is not ours to track.
                let uri = p.text_document.uri;
                if let Some(c) = p.content_changes.into_iter().last()
                    && self.docs.contains_key(&uri)
                {
                    let before = self.related(&uri);
                    let doc = Doc {
                        text: Text::new(c.text),
                        version: Some(p.text_document.version),
                    };
                    self.docs.insert(uri.clone(), doc);
                    self.forget(&uri);
                    self.touch(uri, before, dirty);
                }
            }
            DidSaveTextDocument::METHOD => {
                // with full sync the open text is already current: only a
                // save that brings different text changes anything
                let p: lsp_types::DidSaveTextDocumentParams = serde_json::from_value(n.params)?;
                let uri = p.text_document.uri;
                if let Some(t) = p.text
                    && self.docs.get(&uri).is_none_or(|d| *d.text != *t)
                {
                    let before = self.related(&uri);
                    let version = self.docs.get(&uri).and_then(|d| d.version);
                    let text = Text::new(t);
                    self.docs.insert(uri.clone(), Doc { text, version });
                    self.forget(&uri);
                    self.touch(uri, before, dirty);
                }
            }
            DidCloseTextDocument::METHOD => {
                let p: lsp_types::DidCloseTextDocumentParams = serde_json::from_value(n.params)?;
                let uri = p.text_document.uri;
                // others now see the file on disk instead
                dirty.all |= self.related(&uri);
                self.docs.remove(&uri);
                self.forget(&uri);
                dirty.uris.remove(&uri);
                dirty.closed.push(uri);
            }
            _ => {}
        }
        Ok(())
    }

    /// `uri` changed: it needs diagnostics, and so does every open document
    /// if it is core or an import, before or after the change.
    fn touch(&self, uri: Url, before: bool, dirty: &mut Dirty) {
        dirty.all |= before || self.related(&uri);
        dirty.uris.insert(uri);
    }

    /// Whether a change to `uri` can change the diagnostics of other open
    /// documents: it is core, or an open document imports it or is imported
    /// by it.
    fn related(&self, uri: &Url) -> bool {
        is_core(uri)
            || self
                .docs
                .keys()
                .any(|u| u != uri && (self.imports(u, uri) || self.imports(uri, u)))
    }

    /// Whether the header of `from` imports `to`.
    fn imports(&self, from: &Url, to: &Url) -> bool {
        let (Ok(from_path), Ok(to_path)) = (from.to_file_path(), to.to_file_path()) else {
            return false;
        };
        let Some(text) = self.text(from) else {
            return false;
        };
        let (Some(dir), key) = (from_path.parent(), path_key(&to_path)) else {
            return false;
        };
        oakc::header(&text).into_iter().any(
            |(_, d)| matches!(d, Ok(oakc::Directive::Import(p)) if path_key(&dir.join(&p)) == key),
        )
    }

    fn publish_dirty(&self, dirty: Dirty) -> Res<()> {
        for uri in dirty.closed {
            if !self.docs.contains_key(&uri) {
                self.publish(uri, Vec::new(), None)?;
            }
        }
        let mut uris: Vec<&Url> = if dirty.all {
            self.docs.keys().collect()
        } else {
            dirty
                .uris
                .iter()
                .filter(|u| self.docs.contains_key(u))
                .collect()
        };
        uris.sort();
        for uri in uris {
            let diags = self.diagnostics(uri);
            let version = self.docs.get(uri).and_then(|d| d.version);
            self.publish(uri.clone(), diags, version)?;
        }
        Ok(())
    }

    fn publish(
        &self,
        uri: Url,
        diagnostics: Vec<lsp_types::Diagnostic>,
        version: Option<i32>,
    ) -> Res<()> {
        let params = PublishDiagnosticsParams {
            uri,
            diagnostics,
            version,
        };
        self.conn
            .sender
            .send(Message::Notification(Notification::new(
                PublishDiagnostics::METHOD.to_string(),
                params,
            )))?;
        Ok(())
    }

    /// Text of `uri`: the open buffer if there is one, else the file on disk.
    fn text(&self, uri: &Url) -> Option<Text> {
        match self.docs.get(uri) {
            Some(d) => Some(d.text.clone()),
            None => self.read(&uri.to_file_path().ok()?),
        }
    }

    /// The file at `path` on disk, read again only when its modification
    /// time or length changed since the last read.
    fn read(&self, path: &Path) -> Option<Text> {
        let Ok(meta) = std::fs::metadata(path) else {
            self.disk.borrow_mut().remove(path);
            return None;
        };
        let stamp = (meta.modified().ok(), meta.len());
        if let Some((s, t)) = self.disk.borrow().get(path)
            && *s == stamp
        {
            return Some(t.clone());
        }
        let text = Text::new(std::fs::read_to_string(path).ok()?);
        self.disk
            .borrow_mut()
            .insert(path.to_path_buf(), (stamp, text.clone()));
        Some(text)
    }

    /// Drop the parses of `uri`: its text changed, or it was closed.
    fn forget(&self, uri: &Url) {
        self.parsed.borrow_mut().remove(uri);
    }

    /// `uri` with `text`, parsed with the declarations of `imports`, from the
    /// cache when the text and the imports are the same. The key of a parse
    /// covers its text and its imports' keys, so a change to an import is a
    /// new key for the files that import it.
    fn parse(&self, uri: &Url, text: &Text, imports: &[(u64, FileData)]) -> (u64, FileData) {
        let mut h = std::hash::DefaultHasher::new();
        (text.hash, imports.iter().map(|i| i.0).collect::<Vec<_>>()).hash(&mut h);
        let key = h.finish();
        if let Some(entries) = self.parsed.borrow_mut().get_mut(uri)
            && let Some(k) = entries.iter().position(|e| e.0 == key)
        {
            // most recent first
            let e = entries.remove(k);
            entries.insert(0, e.clone());
            return e;
        }
        let deps: Vec<FileData> = imports.iter().map(|i| i.1.clone()).collect();
        let file = FileData::parse_with(uri, text, &deps);
        let mut cache = self.parsed.borrow_mut();
        let entries = cache.entry(uri.clone()).or_default();
        entries.insert(0, (key, file.clone()));
        entries.truncate(PARSES_PER_FILE);
        (key, file)
    }

    /// The URI of the file at `path`: that of the open document that is this
    /// file, if there is one.
    fn uri_for(&self, path: &Path) -> Option<Url> {
        let key = path_key(path);
        let mut open: Vec<&Url> = self
            .docs
            .keys()
            .filter(|u| u.to_file_path().is_ok_and(|p| path_key(&p) == key))
            .collect();
        open.sort();
        match open.first() {
            Some(u) => Some((*u).clone()),
            None => Url::from_file_path(&key).ok(),
        }
    }

    /// The file at `path` and its text, if it is open or on disk.
    fn load(&self, path: &Path) -> Option<(Url, Text)> {
        let uri = self.uri_for(path)?;
        Some((uri.clone(), self.text(&uri)?))
    }

    /// What `uri` (with `text`) sees: core and its header's imports and embeds.
    fn scope(&self, uri: &Url, text: &str) -> Scope {
        let mut s = Scope::default();
        let Ok(path) = uri.to_file_path() else {
            return s;
        };
        if !is_core(uri) {
            let core = oakc::find_core(&path).unwrap_or_else(|| path.with_file_name(oakc::CORE));
            s.core = self.load(&core);
            if s.core.is_none() {
                s.problems.push(problem(
                    lsp_types::Range::default(),
                    lsp_types::DiagnosticSeverity::WARNING,
                    format!(
                        "no `{}` beside this file: its declarations are not in scope",
                        oakc::CORE
                    ),
                ));
            }
        }
        let dir = path.parent().unwrap_or(Path::new("/"));
        let me = path_key(&path);
        for (line, d) in oakc::header(text) {
            let range = line_range(text, line);
            match d {
                Ok(oakc::Directive::Import(p)) => {
                    let target = dir.join(&p);
                    if path_key(&target) == me {
                        continue;
                    }
                    match self.load(&target) {
                        Some((u, t)) => {
                            if !s.sources().any(|(v, _)| *v == u) {
                                s.imports.push((u, t));
                            }
                        }
                        None => s.problems.push(problem(
                            range,
                            lsp_types::DiagnosticSeverity::ERROR,
                            format!("cannot find the import `{p}` ({})", target.display()),
                        )),
                    }
                }
                Ok(oakc::Directive::Embed(n)) => s.embeds.push((n, line as u32)),
                Err(m) => s
                    .problems
                    .push(problem(range, lsp_types::DiagnosticSeverity::ERROR, m)),
            }
        }
        s
    }

    /// A file whose header imports `uri`: an open document, else a `.oak`
    /// file beside it on disk. `uri` is checked as part of it.
    fn importer(&self, uri: &Url) -> Option<Url> {
        let path = uri.to_file_path().ok()?;
        if is_core(uri) {
            return None;
        }
        let mut open: Vec<&Url> = self.docs.keys().filter(|u| *u != uri).collect();
        open.sort();
        if let Some(u) = open.into_iter().find(|u| self.imports(u, uri)) {
            return Some(u.clone());
        }
        let me = path_key(&path);
        let mut beside: Vec<PathBuf> = std::fs::read_dir(path.parent()?)
            .ok()?
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "oak") && path_key(p) != me)
            .collect();
        beside.sort();
        beside.into_iter().find_map(|p| {
            let u = self.uri_for(&p)?;
            (!self.docs.contains_key(&u) && self.imports(&u, uri)).then_some(u)
        })
    }

    fn diagnostics(&self, uri: &Url) -> Vec<lsp_types::Diagnostic> {
        let Some(text) = self.text(uri) else {
            return Vec::new();
        };
        let scope = self.scope(uri, &text);
        let mut out = scope.problems.clone();
        // open documents publish their own diagnostics
        let open: HashSet<String> = self.docs.keys().map(analysis::source_id).collect();
        // a file another imports is checked as part of that program, which
        // declares what it uses
        let importer = self.importer(uri).and_then(|u| Some((self.text(&u)?, u)));
        out.extend(match importer {
            Some((itext, iuri)) => {
                let iscope = self.scope(&iuri, &itext);
                diagnose(&iuri, &itext, &iscope, uri, &open)
            }
            None => diagnose(uri, &text, &scope, uri, &open),
        });
        out
    }

    /// The parsed file, and the files it sees: core, its imports and the
    /// stand-ins for its embeds.
    fn files(&self, uri: &Url) -> Option<(FileData, Vec<FileData>)> {
        let text = self.text(uri)?;
        let scope = self.scope(uri, &text);
        // each import is parsed once, with core, and the file with them all
        let core: Vec<_> = scope
            .core
            .iter()
            .map(|(u, t)| self.parse(u, t, &[]))
            .collect();
        let mut others = core.clone();
        for (u, t) in &scope.imports {
            let deps = if is_core(u) { &[][..] } else { &core[..] };
            others.push(self.parse(u, t, deps));
        }
        if let Some(stub) = scope.embed_text() {
            others.push(self.parse(&embed_uri(), &Text::new(stub), &[]));
        }
        let (_, file) = self.parse(uri, &text, &others);
        Some((file, others.into_iter().map(|o| o.1).collect()))
    }

    fn request(&mut self, req: Request) -> Res<()> {
        let Request { id, method, params } = req;
        let result = catch_unwind(AssertUnwindSafe(|| self.handle(&method, params)));
        let resp = match result {
            Ok(Ok(v)) => Response::new_ok(id, v),
            Ok(Err((code, msg))) => Response::new_err(id, code as i32, msg),
            Err(_) => Response::new_err(
                id,
                ErrorCode::InternalError as i32,
                "oak-lsp panicked".into(),
            ),
        };
        self.conn.sender.send(Message::Response(resp))?;
        Ok(())
    }

    fn handle(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, Failure> {
        let bad = |e: serde_json::Error| (ErrorCode::InvalidParams, e.to_string());
        match method {
            HoverRequest::METHOD => {
                let p: lsp_types::HoverParams = serde_json::from_value(params).map_err(bad)?;
                let tp = p.text_document_position_params;
                Ok(json(self.hover(&tp.text_document.uri, tp.position)))
            }
            GotoDefinition::METHOD => {
                let p: lsp_types::GotoDefinitionParams =
                    serde_json::from_value(params).map_err(bad)?;
                let tp = p.text_document_position_params;
                Ok(json(self.definition(&tp.text_document.uri, tp.position)))
            }
            GotoTypeDefinition::METHOD => {
                let p: lsp_types::GotoDefinitionParams =
                    serde_json::from_value(params).map_err(bad)?;
                let tp = p.text_document_position_params;
                Ok(json(
                    self.type_definition(&tp.text_document.uri, tp.position),
                ))
            }
            References::METHOD => {
                let p: lsp_types::ReferenceParams = serde_json::from_value(params).map_err(bad)?;
                let tp = p.text_document_position;
                Ok(json(self.references(
                    &tp.text_document.uri,
                    tp.position,
                    p.context.include_declaration,
                )))
            }
            PrepareRenameRequest::METHOD => {
                let p: lsp_types::TextDocumentPositionParams =
                    serde_json::from_value(params).map_err(bad)?;
                Ok(json(self.prepare_rename(&p.text_document.uri, p.position)))
            }
            Rename::METHOD => {
                let p: lsp_types::RenameParams = serde_json::from_value(params).map_err(bad)?;
                let tp = p.text_document_position;
                let edit = self
                    .rename(&tp.text_document.uri, tp.position, &p.new_name)
                    .map_err(|m| (ErrorCode::RequestFailed, m))?;
                Ok(json(edit))
            }
            DocumentSymbolRequest::METHOD => {
                let p: lsp_types::DocumentSymbolParams =
                    serde_json::from_value(params).map_err(bad)?;
                Ok(json(self.document_symbols(&p.text_document.uri)))
            }
            Completion::METHOD => {
                let p: lsp_types::CompletionParams = serde_json::from_value(params).map_err(bad)?;
                let tp = p.text_document_position;
                Ok(json(self.completion(&tp.text_document.uri, tp.position)))
            }
            _ => Err((
                ErrorCode::MethodNotFound,
                format!("unsupported request {method}"),
            )),
        }
    }

    fn hover(&self, uri: &Url, pos: lsp_types::Position) -> Option<Hover> {
        let (file, others) = self.files(uri)?;
        let at = file.index.char_index(pos);
        let (target, range) = analysis::resolve(&file, &others, at)?;
        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: analysis::hover_markdown(&target),
            }),
            range: Some(file.index.range(range.0, range.1)),
        })
    }

    fn definition(&self, uri: &Url, pos: lsp_types::Position) -> Option<GotoDefinitionResponse> {
        let (file, others) = self.files(uri)?;
        let at = file.index.char_index(pos);
        let (target, _) = analysis::resolve(&file, &others, at)?;
        let loc = match target {
            // an embed stand-in: its `// oak: embed` line
            Target::Symbol(f, s) if f.uri.scheme() == EMBED_SCHEME => {
                let text = self.text(uri)?;
                let embeds = self.scope(uri, &text).embeds;
                let line = embeds
                    .iter()
                    .find(|(n, _)| s.name == *n || s.name == format!("{n}_LEN"))
                    .or(embeds.first())?
                    .1;
                Location::new(uri.clone(), line_range(&text, line as usize))
            }
            Target::Symbol(f, s) => {
                Location::new(f.uri.clone(), f.index.range(s.name_range.0, s.name_range.1))
            }
            Target::Local(b, _) => {
                Location::new(file.uri.clone(), file.index.range(b.decl.0, b.decl.1))
            }
            Target::Field(f, r, _) => Location::new(f.uri.clone(), f.index.range(r.0, r.1)),
            _ => return None,
        };
        Some(GotoDefinitionResponse::Scalar(loc))
    }

    fn type_definition(
        &self,
        uri: &Url,
        pos: lsp_types::Position,
    ) -> Option<GotoDefinitionResponse> {
        let (file, others) = self.files(uri)?;
        let at = file.index.char_index(pos);
        let (f, s) = analysis::type_definition(&file, &others, at)?;
        let loc = Location::new(f.uri.clone(), f.index.range(s.name_range.0, s.name_range.1));
        Some(GotoDefinitionResponse::Scalar(loc))
    }

    fn references(
        &self,
        uri: &Url,
        pos: lsp_types::Position,
        include_declaration: bool,
    ) -> Option<Vec<Location>> {
        let (file, others) = self.files(uri)?;
        let at = file.index.char_index(pos);
        let refs = analysis::references(&file, &others, at)?;
        let decl = match analysis::resolve(&file, &others, at)?.0 {
            Target::Symbol(f, s) => Some((f.uri.clone(), s.name_range)),
            Target::Local(b, _) => Some((file.uri.clone(), b.decl)),
            Target::Field(f, r, _) => Some((f.uri.clone(), r)),
            _ => None,
        };
        let loc = |(fi, r): (usize, analysis::CharRange)| {
            let f = if fi == 0 { &file } else { &others[fi - 1] };
            (
                f.uri.clone(),
                r,
                Location::new(f.uri.clone(), f.index.range(r.0, r.1)),
            )
        };
        Some(
            refs.into_iter()
                .map(loc)
                .filter(|(u, _, _)| u.scheme() != EMBED_SCHEME)
                .filter(|(u, r, _)| include_declaration || Some((u.clone(), *r)) != decl)
                .map(|(_, _, l)| l)
                .collect(),
        )
    }

    fn prepare_rename(
        &self,
        uri: &Url,
        pos: lsp_types::Position,
    ) -> Option<lsp_types::PrepareRenameResponse> {
        let (file, others) = self.files(uri)?;
        let at = file.index.char_index(pos);
        analysis::references(&file, &others, at)?;
        let (_, r) = analysis::resolve(&file, &others, at)?;
        Some(lsp_types::PrepareRenameResponse::Range(
            file.index.range(r.0, r.1),
        ))
    }

    fn rename(
        &self,
        uri: &Url,
        pos: lsp_types::Position,
        new_name: &str,
    ) -> Result<Option<lsp_types::WorkspaceEdit>, String> {
        let Some((file, others)) = self.files(uri) else {
            return Ok(None);
        };
        // the other open documents, for a declaration of an import
        let open: Vec<_> = self
            .docs
            .keys()
            .filter(|u| *u != uri)
            .filter_map(|u| self.files(u))
            .collect();
        let at = file.index.char_index(pos);
        let Some(edits) = analysis::rename(&file, &others, &open, at, new_name)? else {
            return Ok(None);
        };
        let mut changes: HashMap<Url, Vec<lsp_types::TextEdit>> = HashMap::new();
        for (f, r) in edits {
            if f.uri.scheme() == EMBED_SCHEME {
                return Err(format!(
                    "`{}` is named by a `// oak: embed` line and the build's `--embed`: rename it there",
                    f.text(r)
                ));
            }
            changes
                .entry(f.uri.clone())
                .or_default()
                .push(lsp_types::TextEdit::new(
                    f.index.range(r.0, r.1),
                    new_name.to_string(),
                ));
        }
        Ok(Some(lsp_types::WorkspaceEdit {
            changes: Some(changes),
            ..Default::default()
        }))
    }

    #[allow(deprecated)]
    fn document_symbols(&self, uri: &Url) -> Option<DocumentSymbolResponse> {
        let text = self.text(uri)?;
        let (_, file) = self.parse(uri, &text, &[]);
        let syms = file
            .symbols
            .iter()
            .map(|s| {
                let (kind, detail) = match s.kind {
                    SymKind::Const => (SymbolKind::CONSTANT, "const"),
                    SymKind::Static => (SymbolKind::VARIABLE, "static"),
                    SymKind::Union => (SymbolKind::STRUCT, "union"),
                    SymKind::Struct => (SymbolKind::STRUCT, "struct"),
                    SymKind::Fn => (SymbolKind::FUNCTION, "fn"),
                    SymKind::Asm => (SymbolKind::FUNCTION, "asm macro"),
                };
                DocumentSymbol {
                    name: s.name.clone(),
                    detail: Some(detail.to_string()),
                    kind,
                    tags: None,
                    deprecated: None,
                    range: file.index.range(s.full_range.0, s.full_range.1),
                    selection_range: file.index.range(s.name_range.0, s.name_range.1),
                    children: None,
                }
            })
            .collect();
        Some(DocumentSymbolResponse::Nested(syms))
    }

    fn completion(&self, uri: &Url, pos: lsp_types::Position) -> Option<CompletionResponse> {
        let (file, others) = self.files(uri)?;
        let at = file.index.char_index(pos);
        Some(CompletionResponse::Array(completion::complete(
            &file, &others, at,
        )))
    }
}

/// Diagnostics for the document `current` from checking `uri` (`text`) with
/// `scope`: `current` is `uri`, or a file it imports. Core is checked alone,
/// as a library. A diagnostic about another file is dropped if that file is
/// in `open` (it shows there), else it is pinned to the top of `current`.
fn diagnose(
    uri: &Url,
    text: &str,
    scope: &Scope,
    current: &Url,
    open: &HashSet<String>,
) -> Vec<lsp_types::Diagnostic> {
    // the compiler holds `Rc`s and must never take the server down
    catch_unwind(AssertUnwindSafe(|| {
        let id = analysis::source_id(uri);
        let cur = analysis::source_id(current);
        let mut files = HashMap::new();
        let mut info = |u: &Url, t: &str| {
            let fi = FileInfo {
                uri: u.clone(),
                index: crate::convert::LineIndex::new(t),
                label: label(u),
            };
            files.insert(analysis::source_id(u), fi);
            Source::new(analysis::source_id(u), t)
        };
        let source = info(uri, text);
        let mut imports: Vec<_> = scope.sources().map(|(u, t)| info(u, t)).collect();
        if let Some(stub) = scope.embed_text() {
            imports.push(info(&embed_uri(), &stub));
        }
        let diags = if is_core(uri) {
            // core.oak is a library: it has no `_entry` of its own
            oakc::compile_lib(source, &imports)
        } else {
            oakc::compile_with(source, &imports).diagnostics
        };
        let diags: Vec<_> = diags
            .into_iter()
            .filter(|d| {
                let spans = d.spans();
                if spans.iter().any(|s| s.source.id == cur) {
                    return true;
                }
                cur == id && spans.first().is_none_or(|s| !open.contains(&s.source.id))
            })
            .collect();
        convert_diagnostics(&diags, &cur, &files)
    }))
    .unwrap_or_else(|_| {
        vec![lsp_types::Diagnostic {
            message: "oak-lsp: the compiler panicked on this file".into(),
            severity: Some(lsp_types::DiagnosticSeverity::WARNING),
            source: Some("oakc".into()),
            ..Default::default()
        }]
    })
}

fn label(uri: &Url) -> String {
    uri.path_segments()
        .and_then(|mut s| s.next_back())
        .unwrap_or("file")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri() -> Url {
        Url::parse("file:///tmp/oak-lsp-test/main.oak").unwrap()
    }

    /// diagnostics of a file alone: no core, no header
    fn diag(uri: &Url, src: &str, _: Option<()>) -> Vec<lsp_types::Diagnostic> {
        diagnose(uri, src, &Scope::default(), uri, &HashSet::new())
    }

    #[test]
    fn reference_has_no_diagnostics() {
        let src = "C struct {\n a: u32,\n}\nS static C\nP static ptr C\n_entry fn \"nude\" {\n  P = &S\n}\n";
        assert!(diag(&uri(), src, None).is_empty());
    }

    #[test]
    fn compile_errors_have_spans_and_clear_when_fixed() {
        let ok = "E union(u32) {\n  a: 8\n  b: _\n}\nX const = E.a.$mask\n_entry fn {\n  asm { mov $d0, X }\n}\n";
        assert!(
            diag(&uri(), ok, None).is_empty(),
            "{:?}",
            diag(&uri(), ok, None)
        );

        // semantic error, not a parse error
        let bad = ok.replace("E.a.$mask", "E.zzz.$mask");
        let d = diag(&uri(), &bad, None);
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(
            d[0].message.contains("no field or property `zzz`"),
            "{}",
            d[0].message
        );
        assert_eq!(d[0].range.start.line, 4);
        assert!(d[0].range.start.character >= 8);

        // unknown name, inside a function
        let bad = ok.replace("asm { mov $d0, X }", "nope!(1)");
        let d = diag(&uri(), &bad, None);
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].message.contains("nope"), "{}", d[0].message);
        assert_eq!(d[0].range.start.line, 6);

        // parse error
        let d = diag(&uri(), "_entry fn {", None);
        assert!(!d.is_empty());
    }

    // ---- the request handlers, as a client drives them ----

    const MAIN: &str = "usz union(u32)\nC struct {\n  flags: usz,\n  n: u32,\n}\nG static C\nH static ptr C\n/// one\nmk fn() C {\n  return G\n}\n_entry fn {\n  let c = mk()\n  c.flags = 1\n  let p = H\n  p.n = c.flags\n  G.\n}\n";

    fn uri_of(name: &str) -> Url {
        Url::parse(&format!("file:///tmp/oak-lsp-smoke/{name}")).unwrap()
    }

    fn server_with(docs: &[(&str, &str)]) -> Server {
        let (conn, _client) = Connection::memory();
        let mut s = Server::new(conn);
        for (n, t) in docs {
            let doc = Doc {
                text: Text::new(*t),
                version: None,
            };
            s.docs.insert(uri_of(n), doc);
        }
        s
    }

    fn pos_of(text: &str, needle: &str, off: usize) -> serde_json::Value {
        let i = text.find(needle).unwrap() + off;
        let line = text[..i].matches('\n').count();
        let col = text[..i].rsplit('\n').next().unwrap().chars().count();
        serde_json::json!({ "line": line, "character": col })
    }

    fn at_params(name: &str, p: serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "textDocument": { "uri": uri_of(name) }, "position": p })
    }

    #[test]
    fn capabilities_advertise_everything() {
        let c = serde_json::to_value(capabilities()).unwrap();
        for k in [
            "hoverProvider",
            "definitionProvider",
            "typeDefinitionProvider",
            "referencesProvider",
            "renameProvider",
            "completionProvider",
            "documentSymbolProvider",
        ] {
            assert!(c.get(k).is_some_and(|v| !v.is_null()), "{k}");
        }
        let trig = c["completionProvider"]["triggerCharacters"]
            .as_array()
            .unwrap();
        for t in [".", "$", "@", ":"] {
            assert!(trig.iter().any(|x| x == t), "{t}");
        }
    }

    #[test]
    fn handlers_answer_hover_definition_type_definition_completion() {
        let core = "PAGE const = 4096\n";
        let s = server_with(&[("main.oak", MAIN), ("core.oak", core)]);
        let call = |m: &str, p: serde_json::Value| s.handle(m, p).unwrap();
        // hover on a local: type and copy semantics
        let h = call(
            "textDocument/hover",
            at_params("main.oak", pos_of(MAIN, "c.flags = 1", 0)),
        );
        let md = h["contents"]["value"].as_str().unwrap();
        assert!(md.contains("let c: C") && md.contains("copy"), "{md}");
        // hover on a field of a pointer local
        let h = call(
            "textDocument/hover",
            at_params("main.oak", pos_of(MAIN, "p.n =", 2)),
        );
        assert!(
            h["contents"]["value"]
                .as_str()
                .unwrap()
                .contains("C.n: u32"),
            "{h}"
        );
        // doc comments show
        let h = call(
            "textDocument/hover",
            at_params("main.oak", pos_of(MAIN, "mk()", 0)),
        );
        assert!(
            h["contents"]["value"].as_str().unwrap().contains("one"),
            "{h}"
        );
        // definition of the local, of the field
        let d = call(
            "textDocument/definition",
            at_params("main.oak", pos_of(MAIN, "c.flags = 1", 0)),
        );
        assert_eq!(d["range"]["start"]["line"], 12, "{d}");
        let d = call(
            "textDocument/definition",
            at_params("main.oak", pos_of(MAIN, "p.n =", 2)),
        );
        assert_eq!(d["range"]["start"]["line"], 3, "{d}");
        // type definition of `p` is `C`
        let t = call(
            "textDocument/typeDefinition",
            at_params("main.oak", pos_of(MAIN, "p.n =", 0)),
        );
        assert_eq!(t["range"]["start"]["line"], 1, "{t}");
        // type definition of a `usz` field jumps to the union
        let t = call(
            "textDocument/typeDefinition",
            at_params("main.oak", pos_of(MAIN, "c.flags = 1", 2)),
        );
        assert_eq!(t["range"]["start"]["line"], 0, "{t}");
        // completion after `G.` on a half-typed line
        let c = call(
            "textDocument/completion",
            at_params("main.oak", pos_of(MAIN, "G.\n}", 2)),
        );
        let labels: Vec<_> = c
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["label"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(labels, ["flags", "n"]);
        // references and rename of the local
        let r = call(
            "textDocument/references",
            serde_json::json!({
                "textDocument": { "uri": uri_of("main.oak") },
                "position": pos_of(MAIN, "c.flags = 1", 0),
                "context": { "includeDeclaration": true },
            }),
        );
        assert_eq!(r.as_array().unwrap().len(), 3, "{r}");
        let r = call(
            "textDocument/references",
            serde_json::json!({
                "textDocument": { "uri": uri_of("main.oak") },
                "position": pos_of(MAIN, "c.flags = 1", 0),
                "context": { "includeDeclaration": false },
            }),
        );
        assert_eq!(r.as_array().unwrap().len(), 2, "{r}");
        let e = call(
            "textDocument/rename",
            serde_json::json!({
                "textDocument": { "uri": uri_of("main.oak") },
                "position": pos_of(MAIN, "c.flags = 1", 0),
                "newName": "cc",
            }),
        );
        let edits = e["changes"][uri_of("main.oak").as_str()]
            .as_array()
            .unwrap();
        assert_eq!(edits.len(), 3);
        assert!(
            s.handle(
                "textDocument/rename",
                serde_json::json!({
                    "textDocument": { "uri": uri_of("main.oak") },
                    "position": pos_of(MAIN, "c.flags = 1", 0),
                    "newName": "let",
                }),
            )
            .is_err()
        );
        let p = call(
            "textDocument/prepareRename",
            at_params("main.oak", pos_of(MAIN, "c.flags = 1", 0)),
        );
        assert_eq!(p["start"]["line"], 13, "{p}");
        // document symbols
        let syms = call(
            "textDocument/documentSymbol",
            serde_json::json!({ "textDocument": { "uri": uri_of("main.oak") } }),
        );
        assert!(syms.as_array().unwrap().len() >= 5);
        assert!(
            s.handle("textDocument/nope", serde_json::json!({}))
                .is_err()
        );
    }

    #[test]
    fn main_loop_publishes_diagnostics_and_answers_requests() {
        let (conn, client) = Connection::memory();
        let t =
            std::thread::spawn(move || Server::new(conn).main_loop().map_err(|e| e.to_string()));
        let open = lsp_types::DidOpenTextDocumentParams {
            text_document: lsp_types::TextDocumentItem::new(
                uri_of("m.oak"),
                "oak".into(),
                1,
                MAIN.into(),
            ),
        };
        client
            .sender
            .send(Message::Notification(Notification::new(
                DidOpenTextDocument::METHOD.into(),
                open,
            )))
            .unwrap();
        // diagnostics arrive first: the half-typed `G.` is a parse error
        let Message::Notification(n) = client.receiver.recv().unwrap() else {
            panic!()
        };
        assert_eq!(n.method, PublishDiagnostics::METHOD);
        let p: PublishDiagnosticsParams = serde_json::from_value(n.params).unwrap();
        assert!(!p.diagnostics.is_empty());
        client
            .sender
            .send(Message::Request(Request::new(
                1.into(),
                "textDocument/hover".into(),
                at_params("m.oak", pos_of(MAIN, "c.flags = 1", 0)),
            )))
            .unwrap();
        let Message::Response(r) = client.receiver.recv().unwrap() else {
            panic!()
        };
        assert!(r.error.is_none());
        assert!(
            r.result.unwrap()["contents"]["value"]
                .as_str()
                .unwrap()
                .contains("let c: C")
        );
        client
            .sender
            .send(Message::Request(Request::new(
                2.into(),
                "shutdown".into(),
                serde_json::Value::Null,
            )))
            .unwrap();
        let Message::Response(_) = client.receiver.recv().unwrap() else {
            panic!()
        };
        client
            .sender
            .send(Message::Notification(Notification::new(
                "exit".into(),
                serde_json::Value::Null,
            )))
            .unwrap();
        t.join().unwrap().unwrap();
    }

    // ---- import headers (I1), core and library diagnostics (I16, I17) ----

    /// A directory of files on disk, removed when dropped.
    struct Fixture(PathBuf);

    impl Fixture {
        fn new(name: &str, files: &[(&str, &str)]) -> Fixture {
            let dir =
                std::env::temp_dir().join(format!("oak-lsp-fixture-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            for (n, t) in files {
                std::fs::write(dir.join(n), t).unwrap();
            }
            Fixture(dir)
        }

        fn uri(&self, name: &str) -> Url {
            Url::from_file_path(std::fs::canonicalize(&self.0).unwrap().join(name)).unwrap()
        }

        /// a server with `open` open, as their text on disk
        fn server(&self, open: &[&str]) -> Server {
            let mut s = server_with(&[]);
            for n in open {
                let text = std::fs::read_to_string(self.0.join(n)).unwrap();
                s.docs.insert(
                    self.uri(n),
                    Doc {
                        text: Text::new(text),
                        version: Some(1),
                    },
                );
            }
            s
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const CORE: &str = include_str!("../../os/core.oak");
    const OS_HEADER: &str = "// oak: import boot.oak\n// oak: embed GOL\n\n";
    const GOL_HEADER: &str = "// oak: import user.oak\n\n";

    fn os_fixture(name: &str, header: &str) -> Fixture {
        let os = format!("{header}{}", include_str!("../../os/os.oak"));
        let gol = format!("{GOL_HEADER}{}", include_str!("../../os/gol.oak"));
        Fixture::new(
            name,
            &[
                ("core.oak", CORE),
                ("os.oak", &os),
                ("boot.oak", include_str!("../../os/boot.oak")),
                ("gol.oak", &gol),
                ("user.oak", include_str!("../../os/user.oak")),
            ],
        )
    }

    fn messages(d: &[lsp_types::Diagnostic]) -> Vec<String> {
        d.iter().map(|d| d.message.clone()).collect()
    }

    #[test]
    fn header_imports_and_embeds_resolve_the_os() {
        let fx = os_fixture("os", OS_HEADER);
        let s = fx.server(&["os.oak", "gol.oak"]);
        for f in ["os.oak", "gol.oak"] {
            let d = s.diagnostics(&fx.uri(f));
            assert!(d.is_empty(), "{f}: {:?}", messages(&d));
        }
        // an import that is not open is read from disk; it is checked as part
        // of the file that imports it, which declares `create_proc`
        let d = s.diagnostics(&fx.uri("boot.oak"));
        assert!(d.is_empty(), "{:?}", messages(&d));

        // navigation follows the imports
        let os = s.text(&fx.uri("os.oak")).unwrap();
        let at = |needle: &str| {
            serde_json::json!({
                "textDocument": { "uri": fx.uri("os.oak") },
                "position": pos_of(&os, needle, 2),
            })
        };
        let def = s.handle("textDocument/definition", at("  boot()")).unwrap();
        assert_eq!(def["uri"], fx.uri("boot.oak").as_str(), "{def}");
        // an embed's definition is its header line
        let boot = s.text(&fx.uri("boot.oak")).unwrap();
        assert!(boot.contains("@GOL"));
        let gol = s.text(&fx.uri("gol.oak")).unwrap();
        let def = s
            .handle(
                "textDocument/definition",
                serde_json::json!({
                    "textDocument": { "uri": fx.uri("gol.oak") },
                    "position": pos_of(&gol, "sys_write!(1", 0),
                }),
            )
            .unwrap();
        assert_eq!(def["uri"], fx.uri("user.oak").as_str(), "{def}");
    }

    #[test]
    fn without_the_header_the_os_has_unknown_names() {
        let fx = os_fixture("os-bare", "");
        let s = fx.server(&["os.oak"]);
        let d = messages(&s.diagnostics(&fx.uri("os.oak")));
        assert!(
            d.iter().any(|m| m.contains("unknown function `boot`")),
            "{d:?}"
        );
    }

    #[test]
    fn embeds_are_declared_and_lead_to_their_header_line() {
        let main = "// oak: embed BLOB\n\n_entry fn \"nude\" {\n  asm { mov $d0, BLOB_LEN }\n  asm { mov $d0, @BLOB }\n  asm { mov $d0, EMBED_COUNT }\n}\n";
        let fx = Fixture::new("embed", &[("core.oak", ""), ("main.oak", main)]);
        let s = fx.server(&["main.oak"]);
        let d = s.diagnostics(&fx.uri("main.oak"));
        assert!(d.is_empty(), "{:?}", messages(&d));
        let def = s
            .handle(
                "textDocument/definition",
                at_uri(&fx.uri("main.oak"), pos_of(main, "@BLOB", 1)),
            )
            .unwrap();
        assert_eq!(def["uri"], fx.uri("main.oak").as_str(), "{def}");
        assert_eq!(def["range"]["start"]["line"], 0, "{def}");
        // hover names where it comes from
        let h = s
            .handle(
                "textDocument/hover",
                at_uri(&fx.uri("main.oak"), pos_of(main, "BLOB_LEN", 0)),
            )
            .unwrap();
        assert!(h.to_string().contains("--embed"), "{h}");
        // references stay out of the stand-in, and renaming it is refused
        let r = s
            .handle(
                "textDocument/references",
                serde_json::json!({
                    "textDocument": { "uri": fx.uri("main.oak") },
                    "position": pos_of(main, "@BLOB", 1),
                    "context": { "includeDeclaration": true },
                }),
            )
            .unwrap();
        assert!(!r.to_string().contains(EMBED_SCHEME), "{r}");
        let e = s
            .handle(
                "textDocument/rename",
                serde_json::json!({
                    "textDocument": { "uri": fx.uri("main.oak") },
                    "position": pos_of(main, "@BLOB", 1),
                    "newName": "B2",
                }),
            )
            .unwrap_err();
        assert_eq!(e.0 as i32, ErrorCode::RequestFailed as i32);
    }

    fn at_uri(uri: &Url, p: serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "textDocument": { "uri": uri }, "position": p })
    }

    #[test]
    fn header_problems_are_diagnosed_on_their_line() {
        let main =
            "// a program\n// oak: import nowhere.oak\n// oak: frob\n\n_entry fn \"nude\" {}\n";
        let fx = Fixture::new("missing", &[("core.oak", ""), ("main.oak", main)]);
        let s = fx.server(&["main.oak"]);
        let d = s.diagnostics(&fx.uri("main.oak"));
        assert_eq!(d.len(), 2, "{:?}", messages(&d));
        assert_eq!(d[0].range.start.line, 1);
        assert!(d[0].message.contains("nowhere.oak"), "{}", d[0].message);
        assert_eq!(d[0].severity, Some(lsp_types::DiagnosticSeverity::ERROR));
        assert_eq!(d[1].range.start.line, 2);
    }

    #[test]
    fn a_missing_core_gives_one_warning() {
        let fx = Fixture::new("nocore", &[("main.oak", "_entry fn \"nude\" {}\n")]);
        let s = fx.server(&["main.oak"]);
        let d = s.diagnostics(&fx.uri("main.oak"));
        assert_eq!(d.len(), 1, "{:?}", messages(&d));
        assert!(d[0].message.contains("core.oak"));
        assert_eq!(d[0].severity, Some(lsp_types::DiagnosticSeverity::WARNING));
        // with core beside it, nothing
        let fx = Fixture::new(
            "core",
            &[("core.oak", ""), ("main.oak", "_entry fn \"nude\" {}\n")],
        );
        assert!(
            fx.server(&["main.oak"])
                .diagnostics(&fx.uri("main.oak"))
                .is_empty()
        );
    }

    #[test]
    fn core_semantic_errors_show_in_core() {
        let core = "K const = 1\nset fn(v: u32) {\n  NOPE = v\n}\n";
        let main = "_entry fn {\n  set(K)\n}\n";
        let fx = Fixture::new("core-errors", &[("core.oak", core), ("main.oak", main)]);
        let s = fx.server(&["core.oak", "main.oak"]);
        let d = s.diagnostics(&fx.uri("core.oak"));
        assert_eq!(d.len(), 1, "{:?}", messages(&d));
        assert_eq!(d[0].range.start.line, 2);
        assert!(d[0].message.contains("NOPE"), "{}", d[0].message);
        // core is open: main doesn't repeat its error
        let d = s.diagnostics(&fx.uri("main.oak"));
        assert!(d.is_empty(), "{:?}", messages(&d));
        // core is not open: main shows it at the top
        let s = fx.server(&["main.oak"]);
        let d = s.diagnostics(&fx.uri("main.oak"));
        assert_eq!(d.len(), 1, "{:?}", messages(&d));
        assert!(d[0].message.starts_with("core.oak:3:"), "{}", d[0].message);
    }

    #[test]
    fn an_imported_library_is_checked_with_its_importer() {
        // `lib.oak` uses `BUF` from the program that imports it
        let lib = "fill fn(v: u32) {\n  BUF = v\n  GONE = v\n}\n";
        let main = "// oak: import lib.oak\n\nBUF static u32\n_entry fn {\n  fill(1)\n}\n";
        let fx = Fixture::new(
            "lib",
            &[("core.oak", ""), ("lib.oak", lib), ("main.oak", main)],
        );
        let s = fx.server(&["lib.oak", "main.oak"]);
        let d = s.diagnostics(&fx.uri("lib.oak"));
        assert_eq!(d.len(), 1, "{:?}", messages(&d));
        assert_eq!(d[0].range.start.line, 2);
        assert!(d[0].message.contains("GONE"), "{}", d[0].message);
        assert!(s.diagnostics(&fx.uri("main.oak")).is_empty());
        // found on disk too, when the importer isn't open
        let s = fx.server(&["lib.oak"]);
        assert_eq!(s.diagnostics(&fx.uri("lib.oak")).len(), 1);
    }

    // ---- the message loop: versions (I18), errors (D8), what is recompiled (E1, E2) ----

    struct Client {
        conn: Connection,
        server: std::thread::JoinHandle<Result<(), String>>,
    }

    impl Client {
        /// queue `msgs`, then start the server: it sees them as one burst
        fn start(msgs: Vec<Message>) -> Client {
            let (conn, client) = Connection::memory();
            for m in msgs {
                client.sender.send(m).unwrap();
            }
            let server = std::thread::spawn(move || {
                Server::new(conn).main_loop().map_err(|e| e.to_string())
            });
            Client {
                conn: client,
                server,
            }
        }

        fn send(&self, m: Message) {
            self.conn.sender.send(m).unwrap();
        }

        fn recv(&self) -> Message {
            self.conn
                .receiver
                .recv_timeout(std::time::Duration::from_secs(20))
                .unwrap()
        }

        fn published(&self) -> PublishDiagnosticsParams {
            match self.recv() {
                Message::Notification(n) if n.method == PublishDiagnostics::METHOD => {
                    serde_json::from_value(n.params).unwrap()
                }
                m => panic!("expected diagnostics, got {m:?}"),
            }
        }

        /// shut down: nothing else may be queued before the response
        fn shutdown(self) {
            self.send(Message::Request(Request::new(
                999.into(),
                "shutdown".into(),
                serde_json::Value::Null,
            )));
            match self.recv() {
                Message::Response(r) => assert_eq!(r.id, 999.into()),
                m => panic!("expected the shutdown response, got {m:?}"),
            }
            self.send(Message::Notification(Notification::new(
                "exit".into(),
                serde_json::Value::Null,
            )));
            self.server.join().unwrap().unwrap();
        }
    }

    fn open(name: &str, version: i32, text: &str) -> Message {
        Message::Notification(Notification::new(
            DidOpenTextDocument::METHOD.into(),
            lsp_types::DidOpenTextDocumentParams {
                text_document: lsp_types::TextDocumentItem::new(
                    uri_of(name),
                    "oak".into(),
                    version,
                    text.into(),
                ),
            },
        ))
    }

    fn change(name: &str, version: i32, text: &str) -> Message {
        Message::Notification(Notification::new(
            DidChangeTextDocument::METHOD.into(),
            lsp_types::DidChangeTextDocumentParams {
                text_document: lsp_types::VersionedTextDocumentIdentifier::new(
                    uri_of(name),
                    version,
                ),
                content_changes: vec![lsp_types::TextDocumentContentChangeEvent {
                    range: None,
                    range_length: None,
                    text: text.into(),
                }],
            },
        ))
    }

    const OK: &str = "_entry fn \"nude\" {}\n";
    const BAD: &str = "_entry fn \"nude\" {\n  nope!(1)\n}\n";

    #[test]
    fn diagnostics_carry_the_version() {
        let c = Client::start(vec![open("a.oak", 7, OK)]);
        let p = c.published();
        assert_eq!(p.uri, uri_of("a.oak"));
        assert_eq!(p.version, Some(7));
        c.send(change("a.oak", 8, BAD));
        let p = c.published();
        assert_eq!(p.version, Some(8));
        // no core beside it, and the error
        assert_eq!(p.diagnostics.len(), 2, "{:?}", messages(&p.diagnostics));
        c.shutdown();
    }

    #[test]
    fn a_burst_is_compiled_once_after_answering_requests() {
        let hover = Message::Request(Request::new(
            1.into(),
            "textDocument/hover".into(),
            at_params("m.oak", pos_of(MAIN, "c.flags = 1", 0)),
        ));
        let c = Client::start(vec![
            open("m.oak", 1, BAD),
            change("m.oak", 2, OK),
            change("m.oak", 3, MAIN),
            hover,
            change("other.oak", 1, OK), // not open: ignored
        ]);
        // the request is answered first, against the text it followed
        match c.recv() {
            Message::Response(r) => {
                assert_eq!(r.id, 1.into());
                assert!(r.result.unwrap().to_string().contains("let c: C"));
            }
            m => panic!("{m:?}"),
        }
        // one publish, for the last version
        let p = c.published();
        assert_eq!((p.uri, p.version), (uri_of("m.oak"), Some(3)));
        c.shutdown();
    }

    #[test]
    fn only_what_changed_is_recompiled() {
        let c = Client::start(vec![
            open("core.oak", 1, "K const = 1\n"),
            open("a.oak", 1, OK),
            open("b.oak", 1, OK),
        ]);
        let mut uris: Vec<_> = (0..3).map(|_| c.published().uri).collect();
        uris.sort();
        assert_eq!(uris, [uri_of("a.oak"), uri_of("b.oak"), uri_of("core.oak")]);
        // a plain document: only itself
        c.send(change("a.oak", 2, BAD));
        assert_eq!(c.published().uri, uri_of("a.oak"));
        // a save with the same text, or none: nothing
        for text in [Some(BAD), None] {
            c.send(Message::Notification(Notification::new(
                DidSaveTextDocument::METHOD.into(),
                lsp_types::DidSaveTextDocumentParams {
                    text_document: lsp_types::TextDocumentIdentifier::new(uri_of("a.oak")),
                    text: text.map(String::from),
                },
            )));
        }
        // core: everything
        c.send(change("core.oak", 2, "K const = 2\n"));
        let mut uris: Vec<_> = (0..3).map(|_| c.published().uri).collect();
        uris.sort();
        assert_eq!(uris, [uri_of("a.oak"), uri_of("b.oak"), uri_of("core.oak")]);
        // closing a plain document clears it and nothing else
        c.send(Message::Notification(Notification::new(
            DidCloseTextDocument::METHOD.into(),
            lsp_types::DidCloseTextDocumentParams {
                text_document: lsp_types::TextDocumentIdentifier::new(uri_of("b.oak")),
            },
        )));
        let p = c.published();
        assert_eq!(p.uri, uri_of("b.oak"));
        assert!(p.diagnostics.is_empty());
        c.shutdown();
    }

    #[test]
    fn an_import_change_rechecks_its_importer() {
        let main = "// oak: import lib.oak\n\n_entry fn {\n  f()\n}\n";
        let c = Client::start(vec![
            open("core.oak", 1, ""),
            open("lib.oak", 1, "f fn {}\n"),
            open("main.oak", 1, main),
            open("solo.oak", 1, OK),
        ]);
        for _ in 0..4 {
            c.published();
        }
        c.send(change("lib.oak", 2, "g fn {}\n"));
        let mut got: Vec<_> = (0..4).map(|_| c.published()).collect();
        got.sort_by(|a, b| a.uri.cmp(&b.uri));
        let main_diags = &got
            .iter()
            .find(|p| p.uri == uri_of("main.oak"))
            .unwrap()
            .diagnostics;
        assert!(
            messages(main_diags)
                .iter()
                .any(|m| m.contains("unknown function `f`")),
            "{:?}",
            messages(main_diags)
        );
        c.shutdown();
    }

    #[test]
    fn bad_messages_get_errors_and_do_not_stop_the_server() {
        let c = Client::start(vec![
            // malformed: logged and skipped
            Message::Notification(Notification::new(
                DidOpenTextDocument::METHOD.into(),
                serde_json::json!({ "textDocument": 5 }),
            )),
            Message::Request(Request::new(
                1.into(),
                "textDocument/nope".into(),
                serde_json::json!({}),
            )),
            Message::Request(Request::new(
                2.into(),
                "textDocument/hover".into(),
                serde_json::json!({ "bogus": true }),
            )),
            open("m.oak", 1, MAIN),
            Message::Request(Request::new(
                3.into(),
                "textDocument/rename".into(),
                serde_json::json!({
                    "textDocument": { "uri": uri_of("m.oak") },
                    "position": pos_of(MAIN, "c.flags = 1", 0),
                    "newName": "let",
                }),
            )),
        ]);
        let code = |id: i32| match c.recv() {
            Message::Response(r) => {
                assert_eq!(r.id, id.into());
                r.error.unwrap().code
            }
            m => panic!("{m:?}"),
        };
        assert_eq!(code(1), ErrorCode::MethodNotFound as i32);
        assert_eq!(code(2), ErrorCode::InvalidParams as i32);
        assert_eq!(code(3), ErrorCode::RequestFailed as i32);
        assert_eq!(c.published().uri, uri_of("m.oak"));
        c.shutdown();
    }

    fn notify(s: &mut Server, method: &str, params: serde_json::Value) -> Dirty {
        let mut dirty = Dirty::default();
        s.notification(Notification::new(method.into(), params), &mut dirty);
        dirty
    }

    #[test]
    fn parses_are_cached_and_follow_changes_to_imports() {
        let fx = Fixture::new(
            "cache",
            &[
                ("core.oak", "K const = 1\n"),
                ("lib.oak", "A const = 1\n"),
                ("main.oak", "// oak: import lib.oak\nX const = A + K\n"),
            ],
        );
        let mut s = fx.server(&["main.oak"]);
        let main = fx.uri("main.oak");
        let lib = fx.uri("lib.oak");
        // X's value and the names main sees
        let seen = |s: &Server| {
            let (f, others) = s.files(&main).unwrap();
            let names: Vec<String> = others
                .iter()
                .flat_map(|o| o.symbols.iter().map(|s| s.name.clone()))
                .collect();
            (f.symbol("X").unwrap().value.clone(), names.join(" "))
        };
        assert_eq!(seen(&s), (Some(oakc::Value::Int(2)), "K A".into()));
        // nothing changed: the same parses
        let (f1, o1) = s.files(&main).unwrap();
        let (f2, o2) = s.files(&main).unwrap();
        assert!(f1.same(&f2) && o1.iter().zip(&o2).all(|(a, b)| a.same(b)));

        // the import changes on disk
        std::fs::write(fx.0.join("lib.oak"), "A const = 41\nB const = 0\n").unwrap();
        assert_eq!(seen(&s), (Some(oakc::Value::Int(42)), "K A B".into()));
        let (f3, o3) = s.files(&main).unwrap();
        assert!(!f3.same(&f1) && o3[0].same(&o1[0]) && !o3[1].same(&o1[1]));

        // open, the editor's text wins over the disk
        notify(
            &mut s,
            DidOpenTextDocument::METHOD,
            serde_json::json!({ "textDocument": {
                "uri": lib, "languageId": "oak", "version": 1, "text": "A const = 100\n" } }),
        );
        assert_eq!(seen(&s), (Some(oakc::Value::Int(101)), "K A".into()));
        notify(
            &mut s,
            DidChangeTextDocument::METHOD,
            serde_json::json!({
                "textDocument": { "uri": lib, "version": 2 },
                "contentChanges": [{ "text": "A const = 7\nC const = 0\n" }],
            }),
        );
        assert_eq!(seen(&s), (Some(oakc::Value::Int(8)), "K A C".into()));

        // closed: back to the disk
        notify(
            &mut s,
            DidCloseTextDocument::METHOD,
            serde_json::json!({ "textDocument": { "uri": lib } }),
        );
        assert_eq!(seen(&s), (Some(oakc::Value::Int(42)), "K A B".into()));

        // core changes on disk: every file sees it
        std::fs::write(fx.0.join("core.oak"), "K const = 1000\n").unwrap();
        assert_eq!(seen(&s), (Some(oakc::Value::Int(1041)), "K A B".into()));
        // the import goes away
        std::fs::remove_file(fx.0.join("lib.oak")).unwrap();
        assert_eq!(seen(&s).1, "K");
        assert!(s.text(&lib).is_none());
    }

    #[test]
    fn an_importer_on_disk_sees_its_import_change() {
        let main_ok = "// oak: import lib.oak\ng fn {\n}\n_entry fn {\n  f()\n}\n";
        let fx = Fixture::new(
            "cache-importer",
            &[
                ("core.oak", "\n"),
                ("lib.oak", "f fn {\n  g()\n}\n"),
                ("main.oak", main_ok),
            ],
        );
        let mut s = fx.server(&["lib.oak"]);
        let lib = fx.uri("lib.oak");
        // lib is checked through main (on disk), which declares `g`
        let d = s.diagnostics(&lib);
        assert!(d.is_empty(), "{:?}", messages(&d));
        std::fs::write(fx.0.join("main.oak"), main_ok.replace("g fn", "gone fn")).unwrap();
        let d = s.diagnostics(&lib);
        assert!(
            messages(&d).iter().any(|m| m.contains("`g`")),
            "{:?}",
            messages(&d)
        );
        // the importer is opened, fixed
        notify(
            &mut s,
            DidOpenTextDocument::METHOD,
            serde_json::json!({ "textDocument": {
                "uri": fx.uri("main.oak"), "languageId": "oak", "version": 1, "text": main_ok } }),
        );
        let d = s.diagnostics(&lib);
        assert!(d.is_empty(), "{:?}", messages(&d));
    }

    /// Timings in release: `cargo test --release -p oak-lsp -- --ignored
    /// bench_os --nocapture`.
    #[test]
    #[ignore]
    fn bench_os() {
        let fx = os_fixture("bench", OS_HEADER);
        let (conn, client) = Connection::memory();
        let mut s = Server::new(conn);
        let os_uri = fx.uri("os.oak");
        let os = std::fs::read_to_string(fx.0.join("os.oak")).unwrap();
        s.docs.insert(
            os_uri.clone(),
            Doc {
                text: Text::new(os.as_str()),
                version: Some(1),
            },
        );
        let hover = serde_json::json!({
            "textDocument": { "uri": os_uri },
            "position": pos_of(&os, "  boot()", 2),
        });
        let n = 200;
        let t = std::time::Instant::now();
        for _ in 0..n {
            s.handle("textDocument/hover", hover.clone()).unwrap();
        }
        let hover_us = t.elapsed().as_micros() / n;
        let t = std::time::Instant::now();
        for v in 0..n {
            let mut dirty = Dirty::default();
            let text = format!("{os}\n// edit {v}\n");
            s.notification(
                Notification::new(
                    DidChangeTextDocument::METHOD.into(),
                    serde_json::json!({
                        "textDocument": { "uri": os_uri, "version": v as i32 + 2 },
                        "contentChanges": [{ "text": text }],
                    }),
                ),
                &mut dirty,
            );
            s.publish_dirty(dirty).unwrap();
            while client.receiver.try_recv().is_ok() {}
        }
        let change_us = t.elapsed().as_micros() / n;
        // hover right after an edit: nothing cached for the new text
        let t = std::time::Instant::now();
        for v in 0..n {
            let mut dirty = Dirty::default();
            let text = format!("{os}\n// again {v}\n");
            s.notification(
                Notification::new(
                    DidChangeTextDocument::METHOD.into(),
                    serde_json::json!({
                        "textDocument": { "uri": os_uri, "version": v as i32 + 1000 },
                        "contentChanges": [{ "text": text }],
                    }),
                ),
                &mut dirty,
            );
            s.handle("textDocument/hover", hover.clone()).unwrap();
        }
        let edit_hover_us = t.elapsed().as_micros() / n;
        // a file whose first fn never closes: recovery of the rest
        let broken = os.replacen("\n_entry fn", "\nbroken fn {\n_entry fn", 1);
        let t = std::time::Instant::now();
        for _ in 0..n {
            FileData::parse(&os_uri, &broken);
        }
        let broken_us = t.elapsed().as_micros() / n;
        let t = std::time::Instant::now();
        for _ in 0..n {
            FileData::parse(&os_uri, &os);
        }
        let clean_us = t.elapsed().as_micros() / n;
        eprintln!(
            "hover {hover_us} us, didChange+publish {change_us} us, didChange+hover {edit_hover_us} us, \
             parse clean {clean_us} us, broken {broken_us} us"
        );
    }
}
