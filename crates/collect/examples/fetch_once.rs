//! Fetch one provider once and print the normalised result as JSON.
//!
//! ```text
//! cargo run -p burndeck-collect --example fetch_once -- codex
//! cargo run -p burndeck-collect --example fetch_once -- codex unofficial
//! cargo run -p burndeck-collect --example fetch_once -- doctor
//! ```
//!
//! The second argument is the account's `source` (`official` by default).
//! The output holds usage numbers only: no token, no identity.
//! Mind the testing rules in `README.md` before running an unofficial path.

use std::time::Instant;

use burndeck_collect::{detect, fetch_account, Ctx};
use burndeck_core::config::AccountConfig;
use burndeck_core::model::{Provider, SourcePref};
use burndeck_core::time::to_iso8601;
use serde_json::json;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let what = args.first().map(String::as_str).unwrap_or("codex");
    // The example keeps nothing: an unused folder stands in for the data dir.
    let ctx = Ctx::from_system(std::env::temp_dir().join("burndeck-example"));

    if what == "doctor" {
        let report = detect::doctor(&ctx);
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
        return;
    }

    let Some(provider) = Provider::parse(what) else {
        eprintln!("unknown provider {what:?}: claude | codex | gemini | grok | doctor");
        std::process::exit(2);
    };
    let source = match args.get(1) {
        None => SourcePref::Official,
        Some(text) => SourcePref::parse(text).unwrap_or_else(|| {
            eprintln!("unknown source {text:?}: official | unofficial | official-then-unofficial");
            std::process::exit(2);
        }),
    };
    let mut account = AccountConfig::new(provider.as_str(), provider, "", "");
    account.source = source;

    let started = Instant::now();
    let result = fetch_account(&account, &ctx);
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let out = match result {
        Ok(reading) => json!({
            "ok": true,
            "elapsed_ms": elapsed_ms,
            "as_of_iso": to_iso8601(reading.as_of),
            "resets_iso": reading.windows.iter()
                .map(|w| w.resets_at.map(to_iso8601))
                .collect::<Vec<_>>(),
            "reading": reading,
        }),
        Err(error) => json!({ "ok": false, "elapsed_ms": elapsed_ms, "error": error }),
    };
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
}
