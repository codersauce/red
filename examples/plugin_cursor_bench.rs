use std::{
    env,
    hint::black_box,
    time::{Duration, Instant},
};

use red::{color::Color, plugin::Runtime};

const WARMUP_ITERATIONS: usize = 200;
const MEASURED_ITERATIONS: usize = 2_000;
const CALLBACK_P95_BUDGET: Duration = Duration::from_millis(4);

struct BenchHost {
    viewport_layout: serde_json::Value,
}

impl BenchHost {
    fn new() -> Self {
        Self {
            viewport_layout: representative_viewport(20),
        }
    }

    fn set_cursor_line(&mut self, line: usize) {
        self.viewport_layout = representative_viewport(line);
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let arguments = env::args().collect::<Vec<_>>();
    let assert_budget = arguments.iter().any(|arg| arg == "--assert");
    let load_only = arguments.iter().any(|arg| arg == "--load-only");
    let plugin_count = arguments
        .iter()
        .find_map(|argument| argument.strip_prefix("--plugins="))
        .map(str::parse)
        .transpose()?
        .unwrap_or(1);
    if plugin_count != 1 && !load_only {
        anyhow::bail!("`--plugins` requires `--load-only`");
    }

    let mut runtime = Runtime::try_new()?;
    let mut host = BenchHost::new();
    runtime.set_snapshot("viewport_layout", host.viewport_layout.clone());
    runtime.set_snapshot("editor_info", representative_editor_info());
    let specifier =
        red::assets::bundled_plugin_specifier("indent_guides.lua").expect("bundled indent guides");
    let load_started = Instant::now();
    for index in 0..plugin_count {
        let name = if plugin_count == 1 {
            "indent_guides".to_string()
        } else {
            format!("indent_guides_{index}")
        };
        runtime
            .load_plugin_from_path(&name, std::path::Path::new(&specifier))
            .await?;
    }
    let load_elapsed = load_started.elapsed();
    println!(
        "lua indent_guides load: count={} total={}us mean={}us",
        plugin_count,
        load_elapsed.as_micros(),
        load_elapsed.as_micros() / u128::try_from(plugin_count).unwrap_or(1).max(1),
    );
    if load_only {
        return Ok(());
    }

    for iteration in 0..WARMUP_ITERATIONS {
        host.set_cursor_line(iteration % 40);
        notify_cursor(&mut runtime, &host, iteration).await?;
    }

    let mut samples = Vec::with_capacity(MEASURED_ITERATIONS);
    for iteration in 0..MEASURED_ITERATIONS {
        host.set_cursor_line(iteration % 40);
        let started = Instant::now();
        notify_cursor(&mut runtime, &host, iteration).await?;
        samples.push(started.elapsed());
    }
    samples.sort_unstable();

    let p50 = percentile(&samples, 50);
    let p95 = percentile(&samples, 95);
    let p99 = percentile(&samples, 99);
    let max = samples.last().copied().unwrap_or_default();
    println!(
        "lua indent_guides cursor callback: count={} p50={}us p95={}us p99={}us max={}us",
        samples.len(),
        p50.as_micros(),
        p95.as_micros(),
        p99.as_micros(),
        max.as_micros(),
    );

    if assert_budget && p95 > CALLBACK_P95_BUDGET {
        anyhow::bail!(
            "Husk callback p95 {}us exceeds {}us budget",
            p95.as_micros(),
            CALLBACK_P95_BUDGET.as_micros()
        );
    }

    Ok(())
}

async fn notify_cursor(
    runtime: &mut Runtime,
    host: &BenchHost,
    iteration: usize,
) -> anyhow::Result<()> {
    let y = iteration % 40;
    runtime.set_snapshot("viewport_layout", host.viewport_layout.clone());
    runtime
        .notify(
            "cursor:moved",
            black_box(serde_json::json!({
                "window_id": 1,
                "x": 8,
                "y": y,
                "lsp_character": 8,
            })),
        )
        .await
}

fn percentile(samples: &[Duration], percentile: usize) -> Duration {
    if samples.is_empty() {
        return Duration::ZERO;
    }
    samples[(samples.len() - 1) * percentile / 100]
}

fn representative_viewport(cursor_y: usize) -> serde_json::Value {
    let rows = (0..48)
        .map(|line| {
            let depth = line % 8;
            let text = format!("{}call_{line}();", "    ".repeat(depth));
            serde_json::json!({
                "line": line,
                "text": text,
                "first_segment": true,
                "indent_width": depth * 4,
            })
        })
        .collect::<Vec<_>>();

    serde_json::json!({
        "buffer_index": 3,
        "revision": 1,
        "vtop": 0,
        "width": 120,
        "height": 48,
        "cursor": { "x": 8, "y": cursor_y },
        "indentation": {
            "shift_width": 4,
            "tab_width": 4,
        },
        "rows": rows,
    })
}

fn representative_editor_info() -> serde_json::Value {
    serde_json::json!({
        "theme": {
            "colors": {
                "editorIndentGuide.background": Color::Rgb { r: 80, g: 80, b: 80 },
                "editorIndentGuide.activeBackground": Color::Rgb { r: 160, g: 160, b: 160 },
                "editor.foreground": Color::Rgb { r: 220, g: 220, b: 220 },
                "editor.background": Color::Rgb { r: 16, g: 16, b: 16 },
            },
            "style": {
                "fg": Color::Rgb { r: 220, g: 220, b: 220 },
                "bg": Color::Rgb { r: 16, g: 16, b: 16 },
            },
            "gutter_style": { "fg": null },
        }
    })
}
