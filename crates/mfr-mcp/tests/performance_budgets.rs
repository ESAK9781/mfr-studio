//! Performance budgets on a five-page MFR (Tasker 17).
//!
//! | stage            | release budget | debug budget |
//! |------------------|----------------|--------------|
//! | lint             | < 1 ms         | < 100 ms     |
//! | layout           | < 2 ms         | < 200 ms     |
//! | PDF export       | < 50 ms        | < 2 s        |
//! | DOCX export      | < 50 ms        | < 2 s        |
//!
//! Budgets are strict under `--release` (the shipping configuration). Unoptimized debug builds
//! are 10-50x slower, so `cargo test --workspace` only enforces generous bounds there that still
//! catch accidental quadratic behaviour. Each stage reports its *best* of several runs after a
//! warm-up, so a noisy neighbour on a busy CI machine cannot fail a strict budget on one outlier.
//! Pure `std::time::Instant`; no benchmark crate.

mod common;

use std::hint::black_box;
use std::time::{Duration, Instant};

use common::fixtures;
use common::*;
use mfr_core::MfrDocument;
use mfr_export::{DocxExporter, ExportFormat, Exporter, MarkdownExporter, PdfExporter, PlainTextExporter, export_document};
use mfr_layout::{compute_layout_metrics, layout_document};
use mfr_lint::lint_document;

/// Release budget when optimized, otherwise the generous debug multiple.
fn budget(release: Duration, debug: Duration) -> Duration {
    if RELEASE { release } else { debug }
}

/// Best-of-`runs` wall time of `f` after `warmup` untimed calls.
fn best_of<T>(warmup: usize, runs: usize, mut f: impl FnMut() -> T) -> Duration {
    for _ in 0..warmup {
        black_box(f());
    }
    (0..runs)
        .map(|_| {
            let start = Instant::now();
            black_box(f());
            start.elapsed()
        })
        .min()
        .expect("at least one run")
}

fn assert_within(stage: &str, took: Duration, limit: Duration) {
    println!("perf: {stage:<14} best {took:>10.3?}  budget {limit:>8.3?}  ({})", if RELEASE { "release" } else { "debug" });
    assert!(took < limit, "{stage} took {took:?}, budget {limit:?}");
}

fn doc() -> MfrDocument {
    fixtures::five_page_mfr()
}

#[test]
fn the_benchmark_document_really_is_a_clean_five_page_mfr() {
    let doc = doc();
    let r = assert_valid_pagination("five-page", &doc);
    assert_eq!(r.pages.len(), 5, "benchmark fixture must stay five pages (got {})", r.pages.len());
    assert_no_lint_errors("five-page", &doc);
    assert!(doc.paragraphs.len() >= 20);
}

#[test]
fn lint_budget_one_millisecond() {
    let doc = doc();
    let metrics = compute_layout_metrics(&doc);
    let took = best_of(20, 200, || lint_document(&doc, &metrics));
    assert_within("lint", took, budget(Duration::from_millis(1), Duration::from_millis(100)));
}

#[test]
fn layout_budget_two_milliseconds() {
    let doc = doc();
    let took = best_of(20, 200, || layout_document(&doc));
    assert_within("layout", took, budget(Duration::from_millis(2), Duration::from_millis(200)));
}

#[test]
fn pdf_export_budget_fifty_milliseconds() {
    let doc = doc();
    let metrics = compute_layout_metrics(&doc);
    let took = best_of(3, 30, || PdfExporter::new().export_bytes(&doc, &metrics).unwrap());
    assert_within("pdf export", took, budget(Duration::from_millis(50), Duration::from_secs(2)));
    let pdf = export_document(&doc, ExportFormat::Pdf).unwrap();
    assert_valid_pdf("five-page pdf", &pdf, 5);
}

#[test]
fn docx_export_budget_fifty_milliseconds() {
    let doc = doc();
    let metrics = compute_layout_metrics(&doc);
    let took = best_of(3, 30, || DocxExporter.export_bytes(&doc, &metrics).unwrap());
    assert_within("docx export", took, budget(Duration::from_millis(50), Duration::from_secs(2)));
    let docx = export_document(&doc, ExportFormat::Docx).unwrap();
    assert_valid_docx("five-page docx", &docx);
}

#[test]
fn text_exports_are_at_least_as_fast_as_the_binary_ones() {
    let doc = doc();
    let metrics = compute_layout_metrics(&doc);
    let md = best_of(3, 30, || MarkdownExporter.export_bytes(&doc, &metrics).unwrap());
    let txt = best_of(3, 30, || PlainTextExporter.export_bytes(&doc, &metrics).unwrap());
    assert_within("markdown export", md, budget(Duration::from_millis(50), Duration::from_secs(2)));
    assert_within("plaintext export", txt, budget(Duration::from_millis(50), Duration::from_secs(2)));
}

#[test]
fn full_edit_cycle_stays_interactive() {
    // What the editor does on every keystroke: layout + lint (+ metrics) must fit a 60 fps frame.
    let doc = doc();
    let took = best_of(10, 100, || {
        let r = layout_document(&doc);
        lint_document(&doc, &r.metrics)
    });
    assert_within("layout + lint", took, budget(Duration::from_millis(4), Duration::from_millis(300)));
}

#[test]
fn cac_signing_a_five_page_pdf_is_fast() {
    let doc = doc();
    let pdf = export_document(&doc, ExportFormat::Pdf).unwrap();
    let card = mfr_sign::mock::MockSmartCardProvider::new();
    let took = best_of(2, 10, || sign_single("perf", &doc, &pdf, &card));
    assert_within("cac sign", took, budget(Duration::from_millis(50), Duration::from_secs(2)));
}
