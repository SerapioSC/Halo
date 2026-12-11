//! `aureola chat` and `aureola ask`: talk to the agent in the terminal.

use std::io::Write;

use anyhow::bail;
use aureola_client::{Client, ClientError};
use aureola_protocol::methods::{ConversationSearchResult, CostSummary};
use aureola_protocol::rpc::codes;
use aureola_protocol::{Event, EventEnvelope, RunOutcome, TokenUsage};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::console::{is_yes, read_line};

type Events = UnboundedReceiver<EventEnvelope>;

/// The interactive loop. Returns when the user leaves (`/exit`, end of input, Ctrl+C at the prompt).
pub async fn chat(client: &Client, events: &mut Events) -> anyhow::Result<()> {
    let cost = client.cost_summary().await?;
    println!("Aureola · {} · today ≈US${:.4}", cost.model, cost.today_usd);
    println!("Type a message. /new starts a new conversation, /cost shows spending, /exit leaves.");
    println!("Ctrl+C stops Aureola while it works.");

    let mut session: Option<String> = None;
    loop {
        println!();
        let line = tokio::select! {
            line = read_line("› ") => line?,
            _ = tokio::signal::ctrl_c() => {
                println!();
                return Ok(());
            }
        };
        let Some(line) = line else { return Ok(()) };
        match line.trim() {
            "" => {}
            "/exit" | "/quit" | "/sair" => return Ok(()),
            "/new" | "/novo" => {
                session = None;
                println!("  (new conversation)");
            }
            "/cost" | "/custo" => print_cost(&client.cost_summary().await?),
            text => turn(client, events, &mut session, text).await?,
        }
    }
}

/// One message: send it, print the run as it happens, answer approvals, show the cost.
pub async fn turn(
    client: &Client,
    events: &mut Events,
    session: &mut Option<String>,
    text: &str,
) -> anyhow::Result<()> {
    let sent = match client.send(session.clone(), text).await {
        Ok(sent) => sent,
        Err(ClientError::Rpc(e)) if e.code == codes::REFUSED => {
            if e.message.contains("unknown conversation") {
                *session = None;
            }
            println!("  ! {}", e.message);
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    *session = Some(sent.session_id.clone());

    let mut out = Output::default();
    loop {
        let envelope = tokio::select! {
            envelope = events.recv() => match envelope {
                Some(envelope) => envelope,
                None => bail!("the daemon closed the connection"),
            },
            _ = tokio::signal::ctrl_c() => {
                out.line("  (stopping…)");
                let _ = client.cancel(&sent.run_id).await;
                continue;
            }
        };
        if envelope.event.run_id() != Some(sent.run_id.as_str()) {
            continue;
        }
        match envelope.event {
            Event::TextDelta { text, .. } => out.text(&text),
            Event::ToolCallStarted { tool, summary, .. } => out.line(&format!("  · {tool}: {summary}")),
            Event::ToolCallFinished { ok, summary, .. } => {
                out.line(&format!("    {} {summary}", if ok { "✓" } else { "✗" }));
            }
            Event::GeminiWaiting { attempt, delay_ms, reason, .. } => out.line(&format!(
                "  … Gemini is busy; trying again in {:.0} s (attempt {attempt}): {reason}",
                (delay_ms as f64 / 1000.0).ceil()
            )),
            Event::ModelChanged { model, .. } => {
                out.line(&format!("  … the model is busy or out of quota; going on with {model}"));
            }
            Event::ApprovalRequested { approval_id, tool, summary, .. } => {
                out.line(&format!("  ? {tool} wants to run:"));
                for line in summary.lines() {
                    out.line(&format!("      {line}"));
                }
                let answer = tokio::select! {
                    answer = read_line("    Allow? [y/N] ") => answer?.unwrap_or_default(),
                    _ = tokio::signal::ctrl_c() => String::new(),
                };
                let approve = is_yes(&answer);
                match client.respond_approval(&approval_id, approve).await {
                    Ok(_) | Err(ClientError::Rpc(_)) => {}
                    Err(e) => return Err(e.into()),
                }
                if !approve {
                    out.line("    (declined)");
                }
            }
            Event::QuestionAsked { question_id, question, options, .. } => {
                out.line(&format!("  ? {question}"));
                for (i, option) in options.iter().enumerate() {
                    out.line(&format!("      {}. {option}", i + 1));
                }
                let typed = tokio::select! {
                    answer = read_line("    > ") => answer?.unwrap_or_default(),
                    _ = tokio::signal::ctrl_c() => String::new(),
                };
                // A number picks an option; anything else is the answer in the user's words.
                let typed = typed.trim();
                let answer = typed
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|i| options.get(i).cloned())
                    .unwrap_or_else(|| typed.to_string());
                match client.answer_question(&question_id, &answer).await {
                    Ok(_) | Err(ClientError::Rpc(_)) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            Event::RunFinished { outcome, message, steps, usage, cost_usd, today_usd, .. } => {
                out.end_text();
                match (outcome, message) {
                    (RunOutcome::Done, Some(note)) => println!("  ! {note}"),
                    (RunOutcome::Done, None) => {}
                    (RunOutcome::Cancelled, _) => println!("  (stopped)"),
                    (_, Some(message)) => println!("  ! {message}"),
                    (_, None) => println!("  ! the request stopped"),
                }
                if steps > 0 {
                    println!("  ── {}", footer(steps, &usage, cost_usd, today_usd));
                }
                return Ok(());
            }
            _ => {}
        }
    }
}

/// Keeps streamed text and status lines from running into each other.
#[derive(Default)]
struct Output {
    mid_text: bool,
}

impl Output {
    fn text(&mut self, text: &str) {
        print!("{text}");
        let _ = std::io::stdout().flush();
        self.mid_text = !text.ends_with('\n');
    }

    fn end_text(&mut self) {
        if self.mid_text {
            println!();
            self.mid_text = false;
        }
    }

    fn line(&mut self, line: &str) {
        self.end_text();
        println!("{line}");
    }
}

fn footer(steps: u32, usage: &TokenUsage, cost_usd: Option<f64>, today_usd: f64) -> String {
    let mut parts = vec![format!("{steps} step{}", if steps == 1 { "" } else { "s" })];
    let mut input = format!("{} in", thousands(usage.input));
    if usage.cached > 0 {
        input.push_str(&format!(" ({} cached)", thousands(usage.cached)));
    }
    parts.push(input);
    let mut output = format!("{} out", thousands(usage.output));
    if usage.thoughts > 0 {
        output.push_str(&format!(" (+{} thinking)", thousands(usage.thoughts)));
    }
    parts.push(output);
    parts.push(match cost_usd {
        Some(cost) => format!("≈US${cost:.4}"),
        None => "cost unknown for this model".into(),
    });
    parts.push(format!("today ≈US${today_usd:.4}"));
    parts.join(" · ")
}

pub fn print_cost(cost: &CostSummary) {
    println!(
        "Today ({} UTC): ≈US${:.4} over {} request{}",
        cost.day,
        cost.today_usd,
        cost.today_runs,
        if cost.today_runs == 1 { "" } else { "s" }
    );
    println!(
        "Limits: US${:.2} per request, US${:.2} per day (agent.* in the config)",
        cost.max_per_run_usd, cost.max_per_day_usd
    );
    match cost.price {
        Some(p) => println!(
            "Model {}: US${} in / US${} out / US${} cached, per 1M tokens",
            cost.model, p.input, p.output, p.cached_input
        ),
        None => println!("Model {}: no price known, so costs show as unknown", cost.model),
    }
    println!("These are paid-tier estimates; on Gemini's free tier the requests cost nothing.");
}

/// The hits of `aureola-cli search`, newest first: when, whose message, and the text around the match.
pub fn print_search_hits(result: &ConversationSearchResult) {
    if result.hits.is_empty() {
        println!("No conversation mentions that.");
        return;
    }
    for hit in &result.hits {
        let who = if hit.role == "user" { "you" } else { "Aureola" };
        let title = hit.title.as_deref().unwrap_or(&hit.session_id);
        let day = if hit.at.len() >= 10 { &hit.at[..10] } else { &hit.at };
        if day.is_empty() {
            println!("[{who}] {title}: {}", hit.snippet);
        } else {
            println!("[{day} · {who}] {title}: {}", hit.snippet);
        }
    }
}

/// `1234567` → `"1,234,567"`.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_footer() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_234_567), "1,234,567");
        let usage = TokenUsage { input: 3_210, cached: 1_024, output: 412, thoughts: 0 };
        assert_eq!(
            footer(2, &usage, Some(0.0039), 0.0123),
            "2 steps · 3,210 in (1,024 cached) · 412 out · ≈US$0.0039 · today ≈US$0.0123"
        );
    }
}
