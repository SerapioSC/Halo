//! `ask_user`: Aureola asks the user something and waits, like a person working next to them would
//! ("Você já fez o login?" → [Ainda não] [Login feito]). The agent answers this call itself (it needs
//! the run's events and its stop button); the tool here only gives the model its description.

use aureola_tools::{BoxFuture, Tier, Tool, ToolCx, ToolError, ToolResult, parse_args};
use serde::Deserialize;
use serde_json::{Value, json};

pub const NAME: &str = "ask_user";
/// Options offered at most (the window shows them as buttons).
pub const MAX_OPTIONS: usize = 4;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Args {
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
}

impl Args {
    /// Checks and tidies the arguments: a question, and 0 to [`MAX_OPTIONS`] short distinct options.
    pub fn parse(args: Value) -> Result<Self, ToolError> {
        let mut args: Self = parse_args(args)?;
        args.question = args.question.trim().to_string();
        if args.question.is_empty() {
            return Err(ToolError("the question is empty".into()));
        }
        let mut options: Vec<String> = Vec::new();
        for option in args.options.drain(..) {
            let option = option.trim().to_string();
            if !option.is_empty() && !options.contains(&option) {
                options.push(option);
            }
        }
        if options.len() > MAX_OPTIONS {
            return Err(ToolError(format!("give at most {MAX_OPTIONS} options")));
        }
        args.options = options;
        Ok(args)
    }
}

pub struct AskUser;

impl Tool for AskUser {
    fn name(&self) -> &'static str {
        NAME
    }

    fn description(&self) -> &'static str {
        "Asks the user a question and waits for the answer. Use it when you need the user to do something only they \
         can do (sign in, solve a captcha, approve something on their phone, plug something in) and must know when \
         it is done, or when a real choice is theirs. Give 2-4 short options written as the user's own reply, e.g. \
         question \"Você já fez o login?\", options [\"Login feito\", \"Ainda não\"]. The user may also answer in their \
         own words. One question at a time; never ask for passwords or codes, the user types those themselves. Do \
         not use it for small talk or to confirm what you were already asked to do."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "question": {"type": "string", "description": "Short, in the user's language."},
                "options": {
                    "type": "array",
                    "items": {"type": "string"},
                    "maxItems": MAX_OPTIONS,
                    "description": "2-4 short answers the user can click, phrased as their reply."
                }
            },
            "required": ["question"]
        })
    }

    fn tier(&self, _args: &Value) -> Tier {
        Tier::Read
    }

    fn describe(&self, args: &Value) -> String {
        args.get("question").and_then(Value::as_str).unwrap_or("pergunta").to_string()
    }

    fn run(&self, _args: Value, _cx: ToolCx) -> BoxFuture<'_, ToolResult> {
        Box::pin(async { Err(ToolError("ask_user is answered by the agent".into())) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_trimmed_deduplicated_and_capped() {
        let args = Args::parse(json!({"question": " Fez o login? ", "options": ["Sim", " Sim ", "", "Não"]})).unwrap();
        assert_eq!(args.question, "Fez o login?");
        assert_eq!(args.options, ["Sim", "Não"]);
        assert!(Args::parse(json!({"question": "  "})).is_err());
        assert!(Args::parse(json!({"question": "x", "options": ["a", "b", "c", "d", "e"]})).is_err());
        assert!(Args::parse(json!({"question": "x", "extra": 1})).is_err());
    }
}
