//! Benchmark du rendu complet du transcript (Étape 0) : frame ratatui sur
//! faux terminal pour un thread de 2 000 messages (~20 000 lignes visuelles),
//! avec/sans blocs de code Rust, streaming actif et au repos, plus le coût
//! direct de `virtualize_rows_with_links`.
//!
//! Format : terminal 120×36 (`RenderBench`), `draw` via `Terminal::draw`.
//! Le cache Markdown est évincé par le rendu lui-même au-delà de 500 entrées,
//! donc des frames répétées re-rendent l'essentiel du transcript.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use rucher_tui::render_bench::{RenderBench, virtualize_rows_with_links};

const MESSAGE_COUNT: usize = 2_000;
/// Largeur des lignes du transcript déduite du terminal 120×36 (sidebar
/// incluse) ; utilisée uniquement pour le bench direct de virtualisation.
const VIRTUALIZE_WIDTH: usize = 90;

fn bench_no_code_idle(c: &mut Criterion) {
    let mut harness = RenderBench::new(MESSAGE_COUNT, false, false);
    c.bench_function("render_2000_messages/no_code/idle", |b| {
        b.iter(|| {
            harness.draw_frame();
        });
    });
}

fn bench_no_code_streaming(c: &mut Criterion) {
    let mut harness = RenderBench::new(MESSAGE_COUNT, false, true);
    c.bench_function("render_2000_messages/no_code/streaming", |b| {
        b.iter(|| {
            harness.append_streaming_delta();
            harness.draw_frame();
        });
    });
}

fn bench_rust_code_idle(c: &mut Criterion) {
    let mut harness = RenderBench::new(MESSAGE_COUNT, true, false);
    c.bench_function("render_2000_messages/rust_code/idle", |b| {
        b.iter(|| {
            harness.draw_frame();
        });
    });
}

fn bench_rust_code_streaming(c: &mut Criterion) {
    let mut harness = RenderBench::new(MESSAGE_COUNT, true, true);
    c.bench_function("render_2000_messages/rust_code/streaming", |b| {
        b.iter(|| {
            harness.append_streaming_delta();
            harness.draw_frame();
        });
    });
}

fn bench_virtualize(c: &mut Criterion) {
    let (lines, links) = RenderBench::fixture_lines(MESSAGE_COUNT, false);
    c.bench_function("virtualize_rows_with_links/no_code", |b| {
        b.iter(|| {
            let rows =
                virtualize_rows_with_links(black_box(&lines), black_box(&links), VIRTUALIZE_WIDTH);
            black_box(rows.len());
        });
    });
    let (lines, links) = RenderBench::fixture_lines(MESSAGE_COUNT, true);
    c.bench_function("virtualize_rows_with_links/rust_code", |b| {
        b.iter(|| {
            let rows =
                virtualize_rows_with_links(black_box(&lines), black_box(&links), VIRTUALIZE_WIDTH);
            black_box(rows.len());
        });
    });
}

fn bench_render(c: &mut Criterion) {
    bench_no_code_idle(c);
    bench_no_code_streaming(c);
    bench_rust_code_idle(c);
    bench_rust_code_streaming(c);
    bench_virtualize(c);
}

criterion_group!(benches, bench_render);
criterion_main!(benches);
