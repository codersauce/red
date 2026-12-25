//! Asks the user's own agent, so only by hand: see `scripts/flare_check.sh`.

use futures::StreamExt;

use super::*;
use crate::{
    config::AgentConfig,
    guide::{sight, voice::Choice},
};

struct Outcome {
    right: bool,
    again: bool,
    first_step: Option<Duration>,
    end: Duration,
    rows: Vec<String>,
}

async fn ask_once(agent: AgentConfig, question: &str, expected: &str) -> Result<Outcome, String> {
    let mut h = Harness::new();
    let lines: String = (1..=60).map(|n| format!("call({n});\n")).collect();
    h.show("/private/place/notes.c", &lines).await;
    let briefing = sight::briefing(&h.editor.guide.catalog);
    let mut voice = Voice::start(Choice::new(&agent), briefing);
    loop {
        match voice.poll() {
            Some(Heard::Ready(_)) => break,
            Some(Heard::Lost(error)) => return Err(error),
            _ => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
    h.editor.guide.session.voice = Some(voice);
    h.guide_key().await;
    h.chars(question).await;
    // A user needs longer than this to type.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let asked = Instant::now();
    h.press(KeyCode::Enter, KeyModifiers::NONE).await;
    let mut first_step = None;
    // The first step and the end can come together, so it looks once more after the end.
    loop {
        let stepped =
            !h.editor.guide.layer.exchange.facts.is_empty() || h.editor.guide.consent.is_wanted();
        if stepped && first_step.is_none() {
            first_step = Some(asked.elapsed());
        }
        if !h.editor.guide.request.is_running() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        h.settle().await;
    }
    let end = asked.elapsed();
    if let Phase::Failed(error) = &h.editor.guide.layer.exchange.phase {
        return Err(error.clone());
    }
    // A question to the user comes only after a pause.
    for _ in 0..20 {
        if h.shows(expected) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        h.settle().await;
    }
    Ok(Outcome {
        // Writing about it is not enough.
        right: first_step.is_some() && h.shows(expected),
        again: h.editor.guide.request.asked_again,
        first_step,
        end,
        rows: h.rows(),
    })
}

fn median_and_slowest_tenth(mut times: Vec<Duration>) -> String {
    times.sort();
    let at = |part: usize| times.get(times.len() * part / 10).copied();
    match (at(5), at(9)) {
        (Some(median), Some(slow)) => {
            format!("median {median:.2?}, slowest tenth {slow:.2?} or more")
        }
        _ => "none".into(),
    }
}

#[tokio::test]
#[ignore = "asks the user's own agent; run scripts/flare_check.sh"]
async fn the_real_model_does_what_it_is_asked() {
    let var = |name: &str| std::env::var(format!("FLARE_{name}")).ok();
    let number = |name: &str| var(name).and_then(|text| text.parse::<usize>().ok());
    let mut agent = AgentConfig {
        flare_model: var("MODEL").filter(|model| !model.is_empty()),
        ..AgentConfig::default()
    };
    if var("AGENT").as_deref() == Some("claude") {
        agent.backend = crate::agent_backend::ids::BackendKind::Claude;
    }
    let question = var("QUESTION").expect("FLARE_QUESTION");
    let expected = var("EXPECTED").expect("FLARE_EXPECTED");
    let count = number("COUNT").unwrap_or(10);
    let results: Vec<_> = futures::stream::iter(0..count)
        .map(|_| ask_once(agent.clone(), &question, &expected))
        .buffer_unordered(number("AT_ONCE").unwrap_or(4))
        .collect()
        .await;

    let (answers, errors): (Vec<_>, Vec<_>) = results.into_iter().partition(Result::is_ok);
    let answers: Vec<_> = answers.into_iter().flatten().collect();
    for error in errors.iter().filter_map(|result| result.as_ref().err()) {
        println!("ERROR {error}");
    }
    for wrong in answers.iter().filter(|answer| !answer.right) {
        println!("WRONG{}", if wrong.again { " twice" } else { "" });
        let rows = wrong.rows.iter().map(|row| row.trim_end());
        rows.filter(|row| row.contains(['▎', '│']) && row.len() > 8)
            .for_each(|row| println!("{row}"));
    }
    let count_of =
        |fits: fn(&Outcome) -> bool| answers.iter().filter(|answer| fits(answer)).count();
    println!(
        "{question:?}: {} of {} right, {} at once and {} when asked again. {} errors.",
        count_of(|answer| answer.right),
        answers.len(),
        count_of(|answer| answer.right && !answer.again),
        count_of(|answer| answer.right && answer.again),
        errors.len(),
    );
    let steps = answers.iter().filter_map(|answer| answer.first_step);
    println!("first step: {}", median_and_slowest_tenth(steps.collect()));
    let ends = answers.iter().map(|answer| answer.end);
    println!("end: {}", median_and_slowest_tenth(ends.collect()));
}
