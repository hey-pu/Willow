pub mod amp;
pub mod claude;
pub mod codebuff;
pub mod codex;
pub mod copilot;
pub mod droid;
pub mod dsh;
pub mod gemini;
pub mod goose;
pub mod hermes;
pub mod jsonl;
pub mod kilo;
pub mod kimi;
pub mod openclaw;
pub mod opencode;
pub mod pi;
pub mod qwen;
pub mod util;
pub mod workbuddy;
pub mod qoder;

use std::path::{Path, PathBuf};

use crate::types::UsageRecord;

/// One supported AI coding agent: where its data lives and how to parse
/// it. `scan_all`, the file watcher, and the settings page all iterate
/// [`ALL`] instead of naming adapters individually.
pub struct AdapterDef {
    pub agent: &'static str,
    pub data_dirs: fn() -> Vec<PathBuf>,
    pub collect_files: fn() -> Vec<PathBuf>,
    pub parse_file: fn(&Path) -> ParseResult<Vec<UsageRecord>>,
    /// Resumable parser for append-only logs: parses complete lines from
    /// a byte offset, resuming from the adapter state saved last time, so
    /// a growing session log is never re-read from the start.
    pub parse_append: Option<AppendParser>,
}

/// `(file, start offset, saved state) -> parse result`.
pub type AppendParser = fn(&Path, u64, Option<&str>) -> ParseResult<AppendParse>;

pub type ParseResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Result of an incremental parse.
pub struct AppendParse {
    pub records: Vec<UsageRecord>,
    /// Byte offset just past the last complete line consumed.
    pub offset: u64,
    /// Opaque adapter state needed to resume at `offset`.
    pub state: Option<String>,
}

pub const ALL: &[AdapterDef] = &[
    AdapterDef {
        agent: claude::AGENT,
        data_dirs: claude::data_dirs,
        collect_files: claude::collect_files,
        parse_file: claude::parse_file,
        parse_append: Some(claude::parse_append),
    },
    AdapterDef {
        agent: codex::AGENT,
        data_dirs: codex::data_dirs,
        collect_files: codex::collect_files,
        parse_file: codex::parse_file,
        parse_append: Some(codex::parse_append),
    },
    AdapterDef {
        agent: kimi::AGENT,
        data_dirs: kimi::data_dirs,
        collect_files: kimi::collect_files,
        parse_file: kimi::parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: gemini::AGENT,
        data_dirs: gemini::data_dirs,
        collect_files: gemini::collect_files,
        parse_file: gemini::parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: opencode::AGENT,
        data_dirs: opencode::data_dirs,
        collect_files: opencode::collect_files,
        parse_file: opencode::parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: openclaw::AGENT,
        data_dirs: openclaw::data_dirs,
        collect_files: openclaw::collect_files,
        parse_file: openclaw::parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: copilot::AGENT,
        data_dirs: copilot::data_dirs,
        collect_files: copilot::collect_files,
        parse_file: copilot::parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: qwen::AGENT,
        data_dirs: qwen::data_dirs,
        collect_files: qwen::collect_files,
        parse_file: qwen::parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: amp::AGENT,
        data_dirs: amp::data_dirs,
        collect_files: amp::collect_files,
        parse_file: amp::parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: droid::AGENT,
        data_dirs: droid::data_dirs,
        collect_files: droid::collect_files,
        parse_file: droid::parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: dsh::AGENT,
        data_dirs: dsh::data_dirs,
        collect_files: dsh::collect_files,
        parse_file: dsh::parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: goose::AGENT,
        data_dirs: goose::data_dirs,
        collect_files: goose::collect_files,
        parse_file: goose::parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: kilo::AGENT,
        data_dirs: kilo::data_dirs,
        collect_files: kilo::collect_files,
        parse_file: kilo::parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: codebuff::AGENT,
        data_dirs: codebuff::data_dirs,
        collect_files: codebuff::collect_files,
        parse_file: codebuff::parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: hermes::AGENT,
        data_dirs: hermes::data_dirs,
        collect_files: hermes::collect_files,
        parse_file: hermes::parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: pi::AGENT,
        data_dirs: pi::data_dirs,
        collect_files: pi::collect_files,
        parse_file: pi::parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: qoder::IDE_AGENT,
        data_dirs: qoder::ide_data_dirs,
        collect_files: qoder::ide_collect_files,
        parse_file: qoder::ide_parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: qoder::CN_AGENT,
        data_dirs: qoder::cn_data_dirs,
        collect_files: qoder::cn_collect_files,
        parse_file: qoder::cn_parse_file,
        parse_append: None,
    },
    AdapterDef {
        agent: workbuddy::AGENT,
        data_dirs: workbuddy::data_dirs,
        collect_files: workbuddy::collect_files,
        parse_file: workbuddy::parse_file,
        parse_append: None,
    },
];

pub fn by_agent(agent: &str) -> Option<&'static AdapterDef> {
    ALL.iter().find(|a| a.agent == agent)
}

pub fn collect_files_in(agent: &str, dirs: &[PathBuf]) -> Vec<PathBuf> {
    match agent {
        claude::AGENT => claude::collect_files_in(dirs),
        codex::AGENT => codex::collect_files_in(dirs),
        kimi::AGENT => kimi::collect_files_in(dirs),
        gemini::AGENT => gemini::collect_files_in(dirs),
        opencode::AGENT => opencode::collect_files_in(dirs),
        openclaw::AGENT => openclaw::collect_files_in(dirs),
        copilot::AGENT => copilot::collect_files_in(dirs),
        qwen::AGENT => qwen::collect_files_in(dirs),
        amp::AGENT => amp::collect_files_in(dirs),
        droid::AGENT => droid::collect_files_in(dirs),
        dsh::AGENT => dsh::collect_files_in(dirs),
        goose::AGENT => goose::collect_files_in(dirs),
        kilo::AGENT => kilo::collect_files_in(dirs),
        codebuff::AGENT => codebuff::collect_files_in(dirs),
        hermes::AGENT => hermes::collect_files_in(dirs),
        pi::AGENT => pi::collect_files_in(dirs),
        qoder::IDE_AGENT => qoder::ide_collect_files_in(dirs),
        qoder::CN_AGENT => qoder::cn_collect_files_in(dirs),
        workbuddy::AGENT => workbuddy::collect_files_in(dirs),
        _ => Vec::new(),
    }
}
