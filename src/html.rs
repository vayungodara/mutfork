//! The report as one HTML page that needs nothing from the network.

use std::fmt::Write;
use std::time::{Duration, SystemTime};

use crate::mutate::Diff;
use crate::report::{CONTEXT, How, Outcome, Report, Tested, counted, human, percent};
use crate::runner::Engine;

const STYLE: &str = include_str!("html/report.css");
const SCRIPT: &str = include_str!("html/report.js");
/// Drawn once, and used by the name of the outcome.
const ICONS: &str = include_str!("html/icons.svg");

/// Whether every mutant had a copy of the database, and none a fork.
fn copied(report: &Report) -> bool {
    report.config.engine == Engine::PgTemplate
}

/// Writes the whole page.
pub fn page(report: &Report) -> String {
    let project = esc(&report.project);
    let on = match copied(report) {
        true => "database copies",
        false => "VM forks",
    };
    let sections = [
        header(report),
        figures(report),
        outcomes(report),
        survivors(report),
        forks(report),
        timeline(report),
        table(report),
        footer(report),
    ]
    .concat();
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{project}: mutation testing on {on}</title>\n<style>\n{STYLE}</style>\n\
         </head>\n<body>\n{ICONS}<main>\n{sections}</main>\n\
         <div id=\"tip\" role=\"status\" hidden></div>\n<script>\n{SCRIPT}</script>\n\
         </body>\n</html>\n"
    )
}

fn header(report: &Report) -> String {
    let config = &report.config;
    let started = report.started.duration_since(SystemTime::UNIX_EPOCH);
    let how = match (config.engine, report.decided(How::Rebuilt)) {
        (Engine::Legacy, _) => "each in its own live fork of one running VM".to_owned(),
        (Engine::PgTemplate, _) => {
            "each on its own copy of the database, in one VM without a single fork".to_owned()
        }
        (Engine::MidTest, alone) => {
            let one = "in one build and one run of the tests, with a live fork of the VM \
                       wherever one first made a difference";
            match alone {
                0 => one.to_owned(),
                _ => format!("{one}, but for {alone} built and tested alone"),
            }
        }
    };
    format!(
        "<header>\n<h1>{}</h1>\n<p>{} tested by <b>mutfork</b>, {how}, {} at a time. \
         <time data-unix=\"{}\"></time></p>\n</header>\n",
        esc(&report.project),
        counted(report.tested.len(), "mutant"),
        config.concurrency,
        started.unwrap_or_default().as_secs(),
    )
}

/// The headline numbers.
fn figures(report: &Report) -> String {
    let mut html = String::from("<dl class=\"figures\">\n");
    let mut figure = |name: &str, value: &str, note: &str| {
        html += &format!("<div><dt>{name}</dt><dd>{value}</dd><dd>{note}</dd></div>\n");
    };
    figure(
        "Mutation score",
        &report.score().map_or("none".to_owned(), percent),
        &format!(
            "{} of {} viable mutants noticed",
            report.noticed(),
            report.viable()
        ),
    );
    let (latency, none) = match copied(report) {
        true => ("Copy latency, p50", "no copy was made"),
        false => ("Fork latency, p50", "no fork ran"),
    };
    match report.forks() {
        Some(forks) => figure(
            latency,
            &human(forks.p50),
            &format!("p95 {}, max {}", human(forks.p95), human(forks.max)),
        ),
        None => figure(latency, "none", none),
    }
    match (report.speedup(), report.baseline) {
        (Some(times), Some(baseline)) => figure(
            "Wall-clock speedup",
            &format!("{times:.2}×"),
            &format!("{} against {}", human(report.wall), human(baseline)),
        ),
        _ => figure(
            "Wall clock",
            &human(report.wall),
            &format!("all mutants, {} at a time", report.config.concurrency),
        ),
    }
    figure(
        "Prepared once",
        &human(report.prepared_once()),
        &format!(
            "boot, setup and build, then reused by {}",
            match copied(report) {
                true => counted(report.tested.len(), "mutant"),
                false => counted(report.tested.len() - report.decided(How::Trunk), "fork"),
            }
        ),
    );
    figure(
        "Left on the cluster",
        &report
            .leaked
            .map_or("unknown".to_owned(), |left| left.to_string()),
        "VMs, disks, points and networks",
    );
    html + "</dl>\n"
}

fn icon(outcome: &Outcome) -> String {
    let label = outcome.label();
    format!("<svg class=\"icon {label}\" aria-hidden=\"true\"><use href=\"#{label}\"/></svg>")
}

fn outcomes(report: &Report) -> String {
    let mut bar = String::new();
    let mut legend = String::new();
    for outcome in &Outcome::ALL {
        let (label, count) = (outcome.label(), report.count(outcome));
        if count > 0 {
            let tip = format!("{count} {label}");
            bar += &format!(
                "<span class=\"{label}\" style=\"flex-grow:{count}\" tabindex=\"0\" \
                 data-tip=\"{tip}\" aria-label=\"{tip}\">{count}</span>"
            );
        }
        legend += &format!("<li>{} {label} <b>{count}</b></li>", icon(outcome));
    }
    format!(
        "<section>\n<h2>Outcomes</h2>\n<div class=\"split\">{bar}</div>\n\
         <ul class=\"legend\">{legend}</ul>\n</section>\n"
    )
}

/// What the tests miss, which is what a reader is here for.
fn survivors(report: &Report) -> String {
    let mut html = String::from("<section>\n<h2>Surviving mutants</h2>\n");
    let count = report.count(&Outcome::Survived);
    if count == 0 {
        return html + "<p>None. The tests noticed every viable mutant.</p>\n</section>\n";
    }
    html += &format!(
        "<p>The tests still pass with {} in place. Each one is a behaviour that nothing checks.</p>\n",
        if count == 1 {
            "this change"
        } else {
            "any of these changes"
        }
    );
    for tested in report.survivors() {
        let mutant = &tested.mutant;
        html += &format!(
            "<article>\n<h3><code>{}:{}</code> {}</h3>\n{}</article>\n",
            esc(&mutant.file),
            mutant.line,
            change(tested),
            diff(&mutant.diff(CONTEXT), mutant.original, mutant.replacement),
        );
    }
    html + "</section>\n"
}

/// The mutation in words.
fn change(tested: &Tested) -> String {
    let original = esc(tested.mutant.original);
    match tested.mutant.replacement {
        "" => format!("<code>{original}</code> deleted"),
        replacement => format!(
            "<code>{original}</code> became <code>{}</code>",
            esc(replacement)
        ),
    }
}

/// A unified diff, with the changed operator marked in both lines.
fn diff(diff: &Diff, original: &str, replacement: &str) -> String {
    let mut rows = String::new();
    let mut row = |class: &str, sign: &str, number: usize, code: &str| {
        rows += &format!(
            "<tr class=\"{class}\"><td>{number}</td><td>{sign}</td><td><code>{code}</code></td></tr>\n"
        );
    };
    let marked = |line: &str, change: &str| {
        let (before, rest) = line.split_at(diff.column);
        let (changed, after) = rest.split_at(change.len());
        format!("{}<mark>{}</mark>{}", esc(before), esc(changed), esc(after))
    };
    for (number, line) in (diff.line - diff.before.len()..).zip(&diff.before) {
        row("", "", number, &esc(line));
    }
    row("gone", "−", diff.line, &marked(diff.original, original));
    row("new", "+", diff.line, &marked(&diff.mutated, replacement));
    for (number, line) in (diff.line + 1..).zip(&diff.after) {
        row("", "", number, &esc(line));
    }
    format!("<div class=\"scroll\"><table class=\"diff\"><tbody>\n{rows}</tbody></table></div>\n")
}

/// One bar for each fork, shortest first, with the percentiles drawn across.
// shortcut: bars get thinner than a pixel past some 500 forks; draw a histogram then.
fn forks(report: &Report) -> String {
    let Some(latency) = report.forks() else {
        return String::new();
    };
    let mut forks: Vec<(Duration, usize)> = (1..)
        .zip(&report.tested)
        .filter_map(|(number, one)| Some((one.timing.fork?, number)))
        .collect();
    forks.sort();
    let (top, step) = scale(latency.max.as_secs_f64() * 1000.0);
    let height = |time: Duration| time.as_secs_f64() * 100_000.0 / top;

    let mut plot = String::new();
    for tick in ticks(top, step) {
        plot += &format!(
            "<i class=\"grid\" style=\"bottom:{:.2}%\"><span>{tick}</span></i>",
            tick * 100.0 / top
        );
    }
    plot += "<div class=\"bars\">";
    for (time, number) in &forks {
        let tip = format!("{}, mutant {number}", human(*time));
        plot += &format!(
            "<span tabindex=\"0\" data-tip=\"{tip}\" aria-label=\"{tip}\">\
             <i style=\"height:{:.2}%\"></i></span>",
            height(*time)
        );
    }
    plot += "</div>";
    for (name, time) in [("p50", latency.p50), ("p95", latency.p95)] {
        plot += &format!(
            "<i class=\"limit {name}\" style=\"bottom:{:.2}%\"><span>{name} {}</span></i>",
            height(time),
            human(time)
        );
    }
    let (title, what, one) = match copied(report) {
        true => (
            "Copy latency",
            "that <code>CREATE DATABASE … TEMPLATE</code> took",
            "copy",
        ),
        false => (
            "Fork latency",
            "from asking for a fork until it runs, its copy of the disk included",
            "fork",
        ),
    };
    format!(
        "<section>\n<h2>{title}</h2>\n<p>Milliseconds {what}. {}, fastest first; the mean \
         is {}.</p>\n<div class=\"plot\">{plot}</div>\n</section>\n",
        counted(latency.count, one),
        human(latency.mean),
    )
}

/// What each worker did when, as one lane for each.
fn timeline(report: &Report) -> String {
    let wall = report.wall.as_secs_f64().max(f64::MIN_POSITIVE);
    let lanes = report.tested.iter().map(|one| one.worker + 1).max();
    let key = |step: &str, name: &str| format!("<li><i class=\"key {step}\"></i> {name}</li>");
    let (fork, build) = (key("fork", "fork"), key("build", "build"));
    let (block, first) = match report.config.engine {
        Engine::Legacy => ("one mutant in its fork", fork + &build),
        Engine::MidTest => (
            "one mutant in its fork",
            key("capture", "capture") + &fork + &build,
        ),
        Engine::PgTemplate => ("one mutant", build + &key("fork", "copy")),
    };
    let mut html = format!(
        "<section>\n<h2>Where the time went</h2>\n<p>Every row is one of the parallel workers, \
         and every block {block}, over the seconds of the run.</p>\n\
         <ul class=\"legend\">{first}{}{}</ul>\n<div class=\"lanes\">\n",
        key("test", "tests"),
        key("cleanup", "removal"),
    );
    for lane in 0..lanes.unwrap_or_default() {
        html += "<div class=\"lane\">";
        for (number, one) in (1..).zip(&report.tested) {
            if one.worker != lane || one.how == How::Trunk {
                continue;
            }
            let timing = &one.timing;
            let mut steps = [
                ("capture", "capture", timing.capture),
                ("fork", "fork", timing.fork),
                ("build", "build", timing.build),
                ("test", "test", timing.test),
                ("cleanup", "cleanup", Some(timing.cleanup)),
            ];
            if copied(report) {
                steps[1].1 = "copy";
                steps.swap(1, 2);
            }
            let mut tip = format!(
                "Mutant {number}, {}: {}",
                one.outcome.label(),
                human(timing.total)
            );
            let mut parts = String::new();
            for (step, name, took) in steps {
                let Some(took) = took else { continue };
                let _ = write!(tip, "\n{name} {}", human(took));
                parts += &format!(
                    "<i class=\"{step}\" style=\"flex-grow:{:.4}\"></i>",
                    took.as_secs_f64()
                );
            }
            html += &format!(
                "<span tabindex=\"0\" data-tip=\"{tip}\" aria-label=\"{tip}\" \
                 style=\"left:{:.3}%;width:{:.3}%\">{parts}</span>",
                timing.started.as_secs_f64() * 100.0 / wall,
                timing.total.as_secs_f64() * 100.0 / wall,
            );
        }
        html += "</div>\n";
    }
    html += "<div class=\"axis\">";
    let (top, step) = scale(wall);
    for tick in ticks(top, step).filter(|tick| *tick <= wall) {
        html += &format!(
            "<span style=\"left:{:.2}%\">{tick} s</span>",
            tick * 100.0 / wall
        );
    }
    html + "</div>\n</div>\n</section>\n"
}

/// A round number at or above `most`, and a round step that divides it.
fn scale(most: f64) -> (f64, f64) {
    let rough = (most / 4.0).max(f64::MIN_POSITIVE);
    let power = 10_f64.powf(rough.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|round| round * power)
        .find(|step| *step >= rough)
        .unwrap_or(rough);
    ((most / step).ceil().max(1.0) * step, step)
}

fn ticks(top: f64, step: f64) -> impl Iterator<Item = f64> {
    // Rounded, so that 0.1 + 0.2 is shown as 0.3.
    (0..=(top / step).round() as u32).map(move |tick| (f64::from(tick) * step * 1e6).round() / 1e6)
}

fn table(report: &Report) -> String {
    let mixed = report.config.engine == Engine::MidTest;
    let mut rows = String::new();
    for (number, one) in (1..).zip(&report.tested) {
        let (mutant, timing) = (&one.mutant, &one.timing);
        let label = one.outcome.label();
        let caught = match &one.outcome {
            Outcome::Error(why) => esc(why),
            // Long names may break after an underscore.
            _ => esc(&one.killed_by.join(", ")).replace('_', "_<wbr>"),
        };
        rows += &format!(
            "<tr><td data-sort=\"{number}\">{number}</td>\
             <td data-sort=\"{label}\"><span class=\"outcome\">{} {label}</span></td>\
             <td data-sort=\"{number}\"><code>{}:{}:{}</code></td><td>{}</td><td>{caught}</td>",
            icon(&one.outcome),
            esc(&mutant.file),
            mutant.line,
            mutant.column,
            change(one),
        );
        if mixed {
            rows += &format!("<td>{}</td>", one.how.label());
        }
        let first = match copied(report) {
            true => [timing.build, timing.fork],
            false => [timing.fork, timing.build],
        };
        for time in first.into_iter().chain([timing.test, Some(timing.total)]) {
            rows += &match time {
                Some(time) => format!(
                    "<td data-sort=\"{}\">{}</td>",
                    time.as_micros(),
                    time.as_millis()
                ),
                None => "<td data-sort=\"-1\">–</td>".to_owned(),
            };
        }
        rows += "</tr>\n";
    }
    let mut heads = vec!["No.", "Outcome", "Place", "Change", "Caught by"];
    if mixed {
        heads.push("Decided by");
    }
    heads.extend(match copied(report) {
        true => ["Build, ms", "Copy, ms"],
        false => ["Fork, ms", "Build, ms"],
    });
    heads.extend(["Tests, ms", "All, ms"]);
    let heads: String = heads
        .iter()
        .map(|head| format!("<th scope=\"col\"><button type=\"button\">{head}</button></th>"))
        .collect();
    format!(
        "<section>\n<h2>All mutants</h2>\n<div class=\"scroll\"><table class=\"results\">\n\
         <thead><tr>{heads}</tr></thead>\n<tbody>\n{rows}</tbody>\n</table></div>\n</section>\n"
    )
}

fn footer(report: &Report) -> String {
    let config = &report.config;
    let mut html = String::from("<footer>\n<h2>How it was run</h2>\n<dl>\n");
    let mut row = |name: &str, value: &str| {
        html += &format!("<dt>{name}</dt><dd>{value}</dd>\n");
    };
    let code = |text: &str| format!("<code>{}</code>", esc(text));
    let prepared = &report.prepared;
    row("Image", &code(&config.image));
    let size = format!(
        "{}, {} of memory",
        counted(config.cpus as usize, "processor"),
        config.memory
    );
    let vm = match copied(report) {
        true => "The VM",
        false => "Each VM",
    };
    row(vm, &esc(&size));
    row("Boot and upload", &human(prepared.boot));
    row(
        "Setup",
        &format!("{} in {}", code(&config.setup), human(prepared.setup)),
    );
    row(
        "First build",
        &format!("{} in {}", code(&config.build), human(prepared.build)),
    );
    if !copied(report) {
        row("Capture of the live VM", &human(prepared.capture));
    }
    row(
        "Tests",
        &format!("{}, given {}", code(&config.test), human(report.timeout)),
    );
    if !config.mutate.is_empty() {
        row("Mutated only", &code(&config.mutate.join(" ")));
    }
    row(
        "Run",
        &format!(
            "{}, mutfork {}",
            code(&config.run),
            env!("CARGO_PKG_VERSION")
        ),
    );
    html + "</dl>\n<p>A speedup here is always one run's wall clock against another's. The \
            mutants' own times are not added up for it: forks that run together share the \
            processors, so each takes longer, and the sum would count that as work done.</p>\n\
            </footer>\n"
}

/// Text made safe for an element or a quoted attribute.
fn esc(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for letter in text.chars() {
        match letter {
            '&' => safe += "&amp;",
            '<' => safe += "&lt;",
            '>' => safe += "&gt;",
            '"' => safe += "&quot;",
            '\'' => safe += "&#39;",
            _ => safe.push(letter),
        }
    }
    safe
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::tests::sample;

    #[test]
    fn the_page_has_every_section_and_needs_no_network() {
        let page = page(&sample());
        for part in [
            "<dt>Mutation score</dt><dd>66.7%</dd><dd>2 of 3 viable mutants noticed</dd>",
            "<dt>Fork latency, p50</dt><dd>250 ms</dd><dd>p95 385 ms, max 400 ms</dd>",
            "<dt>Wall clock</dt><dd>2.5 s</dd><dd>all mutants, 2 at a time</dd>",
            "<dt>Left on the cluster</dt><dd>0</dd>",
            "<h2>Surviving mutants</h2>",
            "<h2>Fork latency</h2>",
            "<h2>Where the time went</h2>",
            "<h2>All mutants</h2>",
        ] {
            assert!(page.contains(part), "no {part}");
        }
        for remote in ["http://", "https://", "src=", "@import", "url("] {
            assert!(!page.contains(remote), "the page asks for {remote}");
        }
    }

    #[test]
    fn a_run_with_forks_in_mid_test_says_how_each_mutant_was_decided() {
        let mut report = sample();
        assert!(!page(&report).contains("Decided by"));
        report.config.engine = Engine::MidTest;
        report.tested[0].how = How::Forked;
        report.tested[0].timing.capture = Some(Duration::from_millis(50));
        report.tested[1].how = How::Trunk;
        let page = page(&report);
        for part in [
            "in one build and one run of the tests",
            "difference, but for 3 built and tested alone",
            "boot, setup and build, then reused by 4 forks",
            "Decided by",
            "<td>mid-test fork</td>",
            "<td>no difference</td>",
            "\ncapture 50 ms",
        ] {
            assert!(page.contains(part), "no {part}");
        }
        assert!(!page.contains("Mutant 2, survived"), "it had no fork");
    }

    #[test]
    fn a_run_without_forks_speaks_of_copies() {
        let mut report = sample();
        report.config.engine = Engine::PgTemplate;
        let page = page(&report);
        for part in [
            "<title>sample: mutation testing on database copies</title>",
            "<dt>Copy latency, p50</dt><dd>250 ms</dd>",
            "then reused by 5 mutants",
            "4 copies, fastest first",
            "\nbuild 500 ms\ncopy 100 ms\ntest 200 ms",
            "<dt>The VM</dt><dd>2 processors, 2G of memory</dd>",
        ] {
            assert!(page.contains(part), "no {part}");
        }
        for wrong in ["Fork latency", "Fork, ms", "in its fork", "Capture of the"] {
            assert!(!page.contains(wrong), "there is {wrong}");
        }
    }

    #[test]
    fn a_speedup_is_shown_only_against_another_run() {
        let mut report = sample();
        assert!(!page(&report).contains("speedup</dt>"));
        report.baseline = Some(Duration::from_secs(4));
        let shown = "<dt>Wall-clock speedup</dt><dd>1.60×</dd><dd>2.5 s against 4.0 s</dd>";
        assert!(page(&report).contains(shown));
    }

    #[test]
    fn a_diff_marks_the_operator_in_both_lines() {
        let page = page(&sample());
        let gone = "<tr class=\"gone\"><td>3</td><td>−</td><td><code>    a + b <mark>&lt;</mark> 3 \
                    &amp;&amp; !(a == b)</code></td></tr>";
        let new = "<tr class=\"new\"><td>3</td><td>+</td><td><code>    a + b <mark>&lt;=</mark> 3 \
                   &amp;&amp; !(a == b)</code></td></tr>";
        assert!(page.contains(gone) && page.contains(new), "{page}");
        let around =
            "<tr class=\"\"><td>1</td><td></td><td><code>// &lt;money&gt;</code></td></tr>";
        assert!(page.contains(around), "{page}");
    }

    #[test]
    fn a_deleted_operator_leaves_an_empty_mark() {
        let report = sample();
        let mutant = &report.tested[3].mutant;
        let html = diff(&mutant.diff(0), mutant.original, mutant.replacement);
        assert!(html.contains("&amp;&amp; <mark>!</mark>(a == b)"), "{html}");
        assert!(html.contains("&amp;&amp; <mark></mark>(a == b)"), "{html}");
    }

    #[test]
    fn text_from_the_project_and_the_cluster_cannot_become_markup() {
        let mut report = sample();
        report.project = "<script>alert('x')</script>".to_owned();
        let page = page(&report);
        assert!(!page.contains("<script>alert"));
        assert!(page.contains("the cluster &lt;went&gt; away"));
        assert!(page.contains("echo &quot;&lt;ready&gt;&quot;"));
    }

    #[test]
    fn a_run_without_survivors_or_forks_has_a_page_too() {
        let mut report = sample();
        report
            .tested
            .retain(|one| matches!(one.outcome, Outcome::Error(_)));
        report.leaked = None;
        let page = page(&report);
        assert!(page.contains("None. The tests noticed every viable mutant."));
        assert!(page.contains("<dd>no fork ran</dd>"));
        assert!(page.contains("<dt>Left on the cluster</dt><dd>unknown</dd>"));
    }

    #[test]
    fn scales_are_round_and_reach_the_top() {
        assert_eq!(scale(301.0), (400.0, 100.0));
        assert_eq!(scale(12.4), (15.0, 5.0));
        assert_eq!(scale(400.0), (400.0, 100.0));
        let (top, step) = scale(0.9);
        assert_eq!(ticks(top, step).last(), Some(1.0));
    }
}
