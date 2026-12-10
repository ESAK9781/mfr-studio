//! `mfr-mcp` — MFR Studio MCP server over stdio.
//!
//! ```text
//! mfr-mcp [--db <path>]
//! ```
//!
//! Reads newline-delimited JSON-RPC 2.0 from stdin and writes responses to stdout.
//! Diagnostics go to stderr only; document content and secrets are never logged.

use std::io::{self, BufWriter};
use std::path::PathBuf;
use std::process::ExitCode;

use mfr_mcp::McpServer;
use mfr_store::LocalStore;

const USAGE: &str = "\
mfr-mcp — MFR Studio Model Context Protocol server (JSON-RPC 2.0 over stdio)

USAGE:
    mfr-mcp [--db <path>]

OPTIONS:
    --db <path>    SQLite database to use instead of the MFR Studio default
                   (use \":memory:\" for a throwaway in-memory store)
    -h, --help     Print this help
    -V, --version  Print version
";

enum DbChoice {
    Default,
    InMemory,
    Path(PathBuf),
}

fn parse_args() -> Result<Option<DbChoice>, String> {
    let mut db = DbChoice::Default;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let arg_str = arg.to_string_lossy();
        if let Some(value) = arg_str.strip_prefix("--db=") {
            db = db_choice(value.into());
            continue;
        }
        match arg_str.as_ref() {
            "--db" => {
                let value = args.next().ok_or("--db requires a path")?;
                db = db_choice(PathBuf::from(value));
            }
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("mfr-mcp {}", mfr_mcp::SERVER_VERSION);
                return Ok(None);
            }
            other => return Err(format!("unknown argument: {other}\n\n{USAGE}")),
        }
    }
    Ok(Some(db))
}

fn db_choice(path: PathBuf) -> DbChoice {
    if path.as_os_str() == ":memory:" {
        DbChoice::InMemory
    } else {
        DbChoice::Path(path)
    }
}

fn main() -> ExitCode {
    let db = match parse_args() {
        Ok(Some(db)) => db,
        Ok(None) => return ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("mfr-mcp: {msg}");
            return ExitCode::from(2);
        }
    };
    let store = match db {
        DbChoice::Default => LocalStore::open_default(),
        DbChoice::InMemory => LocalStore::open_in_memory(),
        DbChoice::Path(p) => LocalStore::open_path(&p),
    };
    let store = match store {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mfr-mcp: failed to open database: {e}");
            return ExitCode::FAILURE;
        }
    };

    let mut server = McpServer::new(store, mfr_sign::default_provider());
    let stdin = io::stdin().lock();
    let stdout = BufWriter::new(io::stdout().lock());
    match server.run(stdin, stdout) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mfr-mcp: i/o error: {e}");
            ExitCode::FAILURE
        }
    }
}
